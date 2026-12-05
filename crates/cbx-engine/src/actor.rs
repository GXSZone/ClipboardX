//! Single-writer `CoreEngineActor` publishing immutable `Arc<RenderSnapshot>` via `ArcSwap`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use arc_swap::ArcSwap;
use cbx_model::{AppConfig, ClipItemId, ClipRowMeta, GroupId, OcrCapabilitySnapshot, VaultRowMeta};
use crossbeam_channel::{Sender, bounded};

use crate::hot_index::{HotIndex, QuerySpec};

/// Immutable read-only snapshot published to the GPUI thread via lock-free `ArcSwap`.
#[derive(Debug, Clone)]
pub struct RenderSnapshot {
    pub generation: u64,
    pub config: Arc<AppConfig>,
    pub rows: Arc<[ClipRowMeta]>,
    pub total_matched: usize,
    pub group_counts: BTreeMap<GroupId, usize>,
    pub vault_rows: Arc<[VaultRowMeta]>,
    pub ocr_capability: Arc<OcrCapabilitySnapshot>,
    pub is_monitoring_paused: bool,
}

impl Default for RenderSnapshot {
    fn default() -> Self {
        Self {
            generation: 0,
            config: Arc::new(AppConfig::default()),
            rows: Arc::from([]),
            total_matched: 0,
            group_counts: BTreeMap::new(),
            vault_rows: Arc::from([]),
            ocr_capability: Arc::new(OcrCapabilitySnapshot::default()),
            is_monitoring_paused: false,
        }
    }
}

/// Exclusive write command bus into `CoreEngineActor`.
#[derive(Debug)]
pub enum EngineCommand {
    SetQuery(QuerySpec),
    HydrateHotRows(Vec<(ClipRowMeta, String)>),
    UpsertHotRow { meta: ClipRowMeta, haystack: String },
    RemoveHotRow(ClipItemId),
    ClearHistoryKeepFavoritesAndAccounts,
    UpdateConfig(Arc<AppConfig>),
    UpdateOcrCapability(Arc<OcrCapabilitySnapshot>),
    SetMonitoringPaused(bool),
    Shutdown,
}

/// Cloneable UI-safe handle reading lock-free snapshots and dispatching commands.
#[derive(Clone)]
pub struct CoreEngineHandle {
    cmd_tx: Sender<EngineCommand>,
    snapshot: Arc<ArcSwap<RenderSnapshot>>,
}

impl CoreEngineHandle {
    /// Spawns the single-writer engine thread and invokes `on_snapshot_published` whenever a new
    /// immutable snapshot is swapped in (driving zero-polling GPUI wakeup).
    pub fn spawn(
        initial_config: Arc<AppConfig>,
        on_snapshot_published: Box<dyn Fn(u64) + Send + Sync>,
    ) -> Self {
        let initial_hide_fav = initial_config.hide_favorites_in_all;
        let initial = RenderSnapshot {
            config: initial_config,
            ..RenderSnapshot::default()
        };
        let snapshot = Arc::new(ArcSwap::from_pointee(initial));
        let snap_worker = Arc::clone(&snapshot);
        let (cmd_tx, cmd_rx) = bounded::<EngineCommand>(256);

        let _ = std::thread::Builder::new()
            .name("cbx-engine-actor".to_owned())
            .spawn(move || {
                let mut index = HotIndex::new();
                let mut active_query = QuerySpec {
                    hide_favorites_in_all: initial_hide_fav,
                    ..QuerySpec::default()
                };
                let gen_counter = AtomicU64::new(1);

                while let Ok(first_cmd) = cmd_rx.recv() {
                    let prev = snap_worker.load_full();
                    let mut next = (*prev).clone();
                    let mut recompute_query = false;
                    let mut should_shutdown = false;

                    // Drain and coalesce all queued commands before running a single query pass.
                    let mut pending = Some(first_cmd);
                    while let Some(cmd) = pending.take().or_else(|| cmd_rx.try_recv().ok()) {
                        match cmd {
                            EngineCommand::SetQuery(q) => {
                                active_query = q;
                                recompute_query = true;
                            }
                            EngineCommand::HydrateHotRows(rows) => {
                                index.hydrate(rows);
                                recompute_query = true;
                            }
                            EngineCommand::UpsertHotRow { meta, haystack } => {
                                index.upsert_front(meta, haystack);
                                recompute_query = true;
                            }
                            EngineCommand::RemoveHotRow(id) => {
                                if index.remove_by_id(id) {
                                    recompute_query = true;
                                }
                            }
                            EngineCommand::ClearHistoryKeepFavoritesAndAccounts => {
                                let _ = index.retain_favorites_and_accounts();
                                recompute_query = true;
                            }
                            EngineCommand::UpdateConfig(cfg) => {
                                active_query.hide_favorites_in_all = cfg.hide_favorites_in_all;
                                next.config = cfg;
                                recompute_query = true;
                            }
                            EngineCommand::UpdateOcrCapability(cap) => {
                                next.ocr_capability = cap;
                            }
                            EngineCommand::SetMonitoringPaused(paused) => {
                                next.is_monitoring_paused = paused;
                            }
                            EngineCommand::Shutdown => {
                                should_shutdown = true;
                                break;
                            }
                        }
                    }

                    if should_shutdown {
                        break;
                    }

                    if recompute_query {
                        let outcome = index.query(&active_query);
                        next.rows = outcome.rows;
                        next.total_matched = outcome.total_matched;
                        next.group_counts = outcome.group_counts;
                    }
                    let generation = gen_counter.fetch_add(1, Ordering::Relaxed);
                    next.generation = generation;
                    snap_worker.store(Arc::new(next));
                    on_snapshot_published(generation);
                }
            });

        Self { cmd_tx, snapshot }
    }

    /// Lock-free O(1) snapshot read for 240Hz UI rendering.
    pub fn snapshot(&self) -> Arc<RenderSnapshot> {
        self.snapshot.load_full()
    }

    pub fn send(&self, cmd: EngineCommand) {
        let _ = self.cmd_tx.send(cmd);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use cbx_model::{ClipItemId, ClipKind, SmartSubtype};

    use super::*;

    #[test]
    fn engine_actor_publishes_lock_free_snapshots_and_clears_unprotected_items() {
        let (tx, rx) = mpsc::channel();
        let engine = CoreEngineHandle::spawn(
            Arc::new(AppConfig::default()),
            Box::new(move |generation| {
                let _ = tx.send(generation);
            }),
        );

        let mk = |id: i64, fav: bool, sens: bool| ClipRowMeta {
            id: ClipItemId(id),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            title: Arc::from(format!("Item {id}")),
            subtitle: Arc::from("App"),
            masked_title: None,
            alias: None,
            group_id: None,
            pin_order: None,
            is_favorite: fav,
            has_ocr: false,
            is_sensitive: sens,
            is_otp: false,
            byte_size: 8,
            thumb_hash: None,
            match_snippet: None,
            created_at_ms: id,
            updated_at_ms: id,
        };

        engine.send(EngineCommand::HydrateHotRows(vec![
            (mk(1, false, false), "item 1".to_owned()),
            (mk(2, true, false), "item 2".to_owned()),
            (mk(3, false, true), "item 3".to_owned()),
        ]));
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());

        engine.send(EngineCommand::ClearHistoryKeepFavoritesAndAccounts);
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());

        // Default config sets `hide_favorites_in_all = true`: only the sensitive item is shown in All.
        let snap = engine.snapshot();
        assert_eq!(snap.total_matched, 1);

        // Switching to Favorites verifies the favorite item was preserved across quick clear.
        engine.send(EngineCommand::SetQuery(QuerySpec {
            tab: cbx_model::FilterTab::Favorites,
            ..QuerySpec::default()
        }));
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
        assert_eq!(engine.snapshot().total_matched, 1);

        // Disabling `hide_favorites_in_all` shows both preserved items (favorite + sensitive).
        engine.send(EngineCommand::SetQuery(QuerySpec {
            hide_favorites_in_all: false,
            ..QuerySpec::default()
        }));
        assert!(rx.recv_timeout(Duration::from_secs(1)).is_ok());
        assert_eq!(engine.snapshot().total_matched, 2);
        engine.send(EngineCommand::Shutdown);
    }
}
