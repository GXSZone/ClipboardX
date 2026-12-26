//! Immutable lock-free UI render snapshots, bounded first-screen projections, and
//! synchronous revocation / suppression gates published via [`ArcSwap`].
//!
//! Snapshots hold only lightweight row projections ([`ClipSummary`], [`Group`], and
//! password-free [`VaultRowMeta`]) so the UI thread renders without locking SQLite or
//! retaining plaintext vault secrets in memory. Every read and stale-reference replay passes
//! through [`SnapshotRevocationGate`] so deleted IDs, locked vaults, tightened privacy rules,
//! or switched datasets never surface stale content.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use arc_swap::{ArcSwap, Guard};
use cbx_domain::{
    ClipItemId, DatasetEpoch, FirstScreenProjection, HistoryProjection, PrivacyEpoch,
    RenderSnapshot, VaultEntryId, VaultEpoch, estimate_clip_summary_bytes,
};

/// Snapshot of the current dataset, vault, and privacy epochs enforced by [`SnapshotRevocationGate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RevocationEpochs {
    pub dataset: DatasetEpoch,
    pub vault: VaultEpoch,
    pub privacy: PrivacyEpoch,
}

/// Lock-free / read-mostly revocation and ID-suppression gate shared between the single-writer
/// engine and every UI read handle.
///
/// Mutations advance the relevant epoch or insert suppressed IDs before exposing any subsequent
/// display frame, preview load, or paste action; explicitly rolled-back mutations call
/// `unsuppress_*` to restore visibility.
#[derive(Debug)]
pub struct SnapshotRevocationGate {
    dataset_epoch: AtomicU64,
    vault_epoch: AtomicU64,
    privacy_epoch: AtomicU64,
    suppressed_clips: RwLock<HashSet<ClipItemId>>,
    suppressed_vault_entries: RwLock<HashSet<VaultEntryId>>,
    vault_transition_lock: Mutex<()>,
}

impl Default for SnapshotRevocationGate {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotRevocationGate {
    /// Creates a new revocation gate initialized at epoch `1` for dataset, vault, and privacy.
    pub fn new() -> Self {
        Self {
            dataset_epoch: AtomicU64::new(1),
            vault_epoch: AtomicU64::new(1),
            privacy_epoch: AtomicU64::new(1),
            suppressed_clips: RwLock::new(HashSet::new()),
            suppressed_vault_entries: RwLock::new(HashSet::new()),
            vault_transition_lock: Mutex::new(()),
        }
    }

    /// Serializes nanosecond-scale in-memory vault epoch transitions and snapshot publications so
    /// a concurrent lock revocation and an unlock publication establish a strict total order with
    /// zero post-lock readable window. Never hold across I/O, KDF, or blocking channels.
    pub fn with_vault_transition_lock<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = self
            .vault_transition_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f()
    }

    /// Reads the current `(dataset, vault, privacy)` epochs atomically.
    pub fn current_epochs(&self) -> RevocationEpochs {
        RevocationEpochs {
            dataset: DatasetEpoch(self.dataset_epoch.load(Ordering::Acquire)),
            vault: VaultEpoch(self.vault_epoch.load(Ordering::Acquire)),
            privacy: PrivacyEpoch(self.privacy_epoch.load(Ordering::Acquire)),
        }
    }

    /// Advances the dataset epoch (for storage reload, archive import, or data-directory switch),
    /// invalidating all prior snapshots and clearing per-item suppression sets from the old dataset.
    pub fn bump_dataset_epoch(&self) -> DatasetEpoch {
        let next = self.dataset_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        if let Ok(mut guard) = self.suppressed_clips.write() {
            guard.clear();
        }
        if let Ok(mut guard) = self.suppressed_vault_entries.write() {
            guard.clear();
        }
        DatasetEpoch(next)
    }

    /// Advances the vault authorization epoch immediately on lock, timeout, passphrase rotation,
    /// or reset so stale vault snapshots and delayed callbacks yield zero vault rows.
    pub fn bump_vault_epoch(&self) -> VaultEpoch {
        let next = self.vault_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        VaultEpoch(next)
    }

    /// Advances the privacy epoch when display privacy rules tighten so previously unmasked
    /// snapshots cannot render or be replayed.
    pub fn bump_privacy_epoch(&self) -> PrivacyEpoch {
        let next = self.privacy_epoch.fetch_add(1, Ordering::AcqRel) + 1;
        PrivacyEpoch(next)
    }

    /// Immediately suppresses `ids` from every display, preview, and paste path.
    pub fn suppress_clips(&self, ids: &[ClipItemId]) {
        if ids.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.suppressed_clips.write() {
            guard.extend(ids.iter().copied());
        }
    }

    /// Re-enables visibility for `ids` after a confirmed rollback or explicit restore.
    pub fn unsuppress_clips(&self, ids: &[ClipItemId]) {
        if ids.is_empty() {
            return;
        }
        if let Ok(mut guard) = self.suppressed_clips.write() {
            for id in ids {
                guard.remove(id);
            }
        }
    }

    /// Suppresses a deleted vault entry immediately.
    pub fn suppress_vault_entry(&self, id: VaultEntryId) {
        if let Ok(mut guard) = self.suppressed_vault_entries.write() {
            guard.insert(id);
        }
    }

    /// Re-enables a vault entry after an uncommitted failure rollback.
    pub fn unsuppress_vault_entry(&self, id: VaultEntryId) {
        if let Ok(mut guard) = self.suppressed_vault_entries.write() {
            guard.remove(&id);
        }
    }

    /// Returns `true` when `id` is currently suppressed.
    pub fn is_clip_suppressed(&self, id: ClipItemId) -> bool {
        self.suppressed_clips
            .read()
            .is_ok_and(|guard| guard.contains(&id))
    }

    /// Returns `true` when `id` is currently suppressed.
    pub fn is_vault_suppressed(&self, id: VaultEntryId) -> bool {
        self.suppressed_vault_entries
            .read()
            .is_ok_and(|guard| guard.contains(&id))
    }

    /// Verifies whether a preview/copy/paste operation referencing `id` from a snapshot stamped
    /// with `(snap_dataset, snap_privacy)` is still authorized.
    pub fn authorize_clip_access(
        &self,
        id: ClipItemId,
        snap_dataset: DatasetEpoch,
        snap_privacy: PrivacyEpoch,
    ) -> bool {
        let epochs = self.current_epochs();
        snap_dataset == epochs.dataset
            && snap_privacy == epochs.privacy
            && !self.is_clip_suppressed(id)
    }

    /// Verifies whether a vault preview/copy/autofill operation referencing `id` from a snapshot
    /// stamped with `(snap_dataset, snap_vault)` is still authorized.
    pub fn authorize_vault_access(
        &self,
        id: VaultEntryId,
        snap_dataset: DatasetEpoch,
        snap_vault: VaultEpoch,
    ) -> bool {
        let epochs = self.current_epochs();
        snap_dataset == epochs.dataset
            && snap_vault == epochs.vault
            && !self.is_vault_suppressed(id)
    }

    /// Sanitizes a [`RenderSnapshot`] against the live epochs and suppression sets.
    ///
    /// - Stale `dataset_epoch` or `privacy_epoch`: returns an unconfirmed safe empty snapshot.
    /// - Stale `vault_epoch`: strips `vault_rows` and forces `vault_unlocked = false`.
    /// - Suppressed clip or vault IDs: strips matching rows cleanly.
    /// - Already valid with no suppressed hits: returns `Arc::clone(snap)` with zero allocation.
    pub fn sanitize_render_snapshot(&self, snap: &Arc<RenderSnapshot>) -> Arc<RenderSnapshot> {
        let history = self.sanitize_history_projection(&snap.history_projection());
        let can_read_vault = history.vault_unlocked && history.confirmed;
        let guard = self.suppressed_vault_entries.read();
        let unchanged = Arc::ptr_eq(&history, &snap.history_projection());
        let rows = if !can_read_vault {
            if unchanged && snap.vault_rows.is_empty() {
                return Arc::clone(snap);
            }
            Arc::from([])
        } else if let Ok(guard) = guard {
            if guard.is_empty() || !snap.vault_rows.iter().any(|row| guard.contains(&row.id)) {
                if unchanged {
                    return Arc::clone(snap);
                }
                Arc::clone(&snap.vault_rows)
            } else {
                snap.vault_rows
                    .iter()
                    .filter(|row| !guard.contains(&row.id))
                    .cloned()
                    .collect()
            }
        } else {
            Arc::from([])
        };
        Arc::new(RenderSnapshot::from_projection(history, rows))
    }

    /// Rechecks a history-only projection without consulting vault row data.
    pub fn sanitize_history_projection(
        &self,
        projection: &Arc<HistoryProjection>,
    ) -> Arc<HistoryProjection> {
        let epochs = self.current_epochs();
        if !projection.matches_dataset_and_privacy(epochs.dataset, epochs.privacy) {
            let mut safe = HistoryProjection::empty();
            safe.revision = projection.revision;
            safe.dataset_epoch = epochs.dataset;
            safe.vault_epoch = epochs.vault;
            safe.privacy_epoch = epochs.privacy;
            safe.active_tab = projection.active_tab;
            safe.active_group_id = projection.active_group_id;
            safe.search_query = Arc::clone(&projection.search_query);
            safe.active_app = projection.active_app.clone();
            safe.query_limit = projection.query_limit;
            return Arc::new(safe);
        }
        let clips = self.suppressed_clips.read();
        let has_suppressed_clip = clips.as_ref().is_ok_and(|guard| {
            !guard.is_empty() && projection.clips.iter().any(|clip| guard.contains(&clip.id))
        });
        let vault_revoked = !projection.matches_vault_epoch(epochs.vault);
        if !has_suppressed_clip && !vault_revoked {
            return Arc::clone(projection);
        }
        let mut safe = (**projection).clone();
        if has_suppressed_clip && let Ok(guard) = clips {
            let filtered: Vec<_> = safe
                .clips
                .iter()
                .filter(|clip| !guard.contains(&clip.id))
                .cloned()
                .collect();
            safe.projected_bytes = filtered.iter().map(estimate_clip_summary_bytes).sum();
            safe.clips = Arc::from(filtered);
        }
        if vault_revoked {
            safe.vault_unlocked = false;
        }
        Arc::new(safe)
    }

    /// Sanitizes a [`FirstScreenProjection`] against the live epochs and suppression sets.
    pub fn sanitize_first_screen(
        &self,
        proj: &Arc<FirstScreenProjection>,
    ) -> Arc<FirstScreenProjection> {
        let epochs = self.current_epochs();
        if proj.dataset_epoch != epochs.dataset || proj.privacy_epoch != epochs.privacy {
            return Arc::new(FirstScreenProjection::unconfirmed_empty(
                epochs.dataset,
                epochs.vault,
                epochs.privacy,
                proj.data_revision,
            ));
        }

        let vault_revoked = proj.vault_epoch != epochs.vault;
        let has_suppressed_clip = self
            .suppressed_clips
            .read()
            .is_ok_and(|g| !g.is_empty() && proj.clips.iter().any(|c| g.contains(&c.id)));

        if !vault_revoked && !has_suppressed_clip {
            return Arc::clone(proj);
        }

        let mut cleaned = (**proj).clone();
        if has_suppressed_clip && let Ok(guard) = self.suppressed_clips.read() {
            let filtered: Vec<_> = cleaned
                .clips
                .iter()
                .filter(|c| !guard.contains(&c.id))
                .cloned()
                .collect();
            cleaned.projected_bytes = filtered.iter().map(estimate_clip_summary_bytes).sum();
            cleaned.clips = Arc::from(filtered);
        }
        if vault_revoked {
            // Preserve the projection's original stale `vault_epoch` rather than re-stamping it.
            cleaned.vault_unlocked = false;
        }
        Arc::new(cleaned)
    }
}

/// Wait-free read handle shared with UI views for zero-contention, revocation-checked snapshot access.
#[derive(Clone, Debug)]
pub struct SnapshotReadHandle {
    snapshot: Arc<ArcSwap<RenderSnapshot>>,
    first_screen: Arc<ArcSwap<FirstScreenProjection>>,
    gate: Arc<SnapshotRevocationGate>,
}

impl SnapshotReadHandle {
    pub fn new(
        snapshot: Arc<ArcSwap<RenderSnapshot>>,
        first_screen: Arc<ArcSwap<FirstScreenProjection>>,
        gate: Arc<SnapshotRevocationGate>,
    ) -> Self {
        Self {
            snapshot,
            first_screen,
            gate,
        }
    }

    pub fn from_snapshot(initial: RenderSnapshot) -> Self {
        let gate = Arc::new(SnapshotRevocationGate::new());
        let epochs = gate.current_epochs();
        let first_screen = FirstScreenProjection::unconfirmed_empty(
            epochs.dataset,
            epochs.vault,
            epochs.privacy,
            initial.data_revision,
        );
        Self {
            snapshot: Arc::new(ArcSwap::from_pointee(initial)),
            first_screen: Arc::new(ArcSwap::from_pointee(first_screen)),
            gate,
        }
    }

    /// Loads the latest [`RenderSnapshot`] filtered through [`SnapshotRevocationGate`].
    pub fn load(&self) -> Arc<RenderSnapshot> {
        self.load_full()
    }

    /// Loads the raw lock-free guard pointing to the latest published [`RenderSnapshot`].
    pub fn load_raw(&self) -> Guard<Arc<RenderSnapshot>> {
        self.snapshot.load()
    }

    /// Loads the latest [`RenderSnapshot`] filtered through [`SnapshotRevocationGate`].
    pub fn load_full(&self) -> Arc<RenderSnapshot> {
        let raw = self.snapshot.load_full();
        self.gate.sanitize_render_snapshot(&raw)
    }

    /// Reads the history side of the current publication without loading any vault projection.
    pub fn load_history_projection(&self) -> Arc<HistoryProjection> {
        let current = self.snapshot.load();
        self.sanitize_history_projection(&current.history_projection())
    }

    pub fn sanitize_history_projection(
        &self,
        stale: &Arc<HistoryProjection>,
    ) -> Arc<HistoryProjection> {
        self.gate.sanitize_history_projection(stale)
    }

    /// Loads the bounded first-screen safe projection filtered through [`SnapshotRevocationGate`].
    pub fn load_first_screen(&self) -> Arc<FirstScreenProjection> {
        let raw = self.first_screen.load_full();
        self.gate.sanitize_first_screen(&raw)
    }

    /// Re-checks a previously retained [`RenderSnapshot`] reference against the live revocation gate.
    pub fn sanitize_stale_snapshot(&self, stale: &Arc<RenderSnapshot>) -> Arc<RenderSnapshot> {
        self.gate.sanitize_render_snapshot(stale)
    }

    /// Re-checks a previously retained [`FirstScreenProjection`] reference against the live gate.
    pub fn sanitize_stale_first_screen(
        &self,
        stale: &Arc<FirstScreenProjection>,
    ) -> Arc<FirstScreenProjection> {
        self.gate.sanitize_first_screen(stale)
    }

    /// Returns the live `(dataset, vault, privacy)` epochs without locking.
    pub fn live_epochs(&self) -> (DatasetEpoch, VaultEpoch, PrivacyEpoch) {
        let e = self.gate.current_epochs();
        (e.dataset, e.vault, e.privacy)
    }

    /// Verifies clip access authorization against the live revocation gate.
    pub fn authorize_clip_access(
        &self,
        id: ClipItemId,
        snap_dataset: DatasetEpoch,
        snap_privacy: PrivacyEpoch,
    ) -> bool {
        self.gate
            .authorize_clip_access(id, snap_dataset, snap_privacy)
    }

    /// Verifies vault access authorization against the live revocation gate.
    pub fn authorize_vault_access(
        &self,
        id: VaultEntryId,
        snap_dataset: DatasetEpoch,
        snap_vault: VaultEpoch,
    ) -> bool {
        self.gate
            .authorize_vault_access(id, snap_dataset, snap_vault)
    }

    /// Returns the shared revocation gate for immediate authorization and suppression checks.
    pub fn gate(&self) -> &Arc<SnapshotRevocationGate> {
        &self.gate
    }

    /// Returns the monotonic revision number of the currently published snapshot.
    pub fn revision(&self) -> u64 {
        self.snapshot.load().revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbx_domain::{ClipKind, ClipSummary, FilterTab, SmartSubtype, VaultCategory, VaultRowMeta};

    fn sample_clip(id: i64, text: &str) -> ClipSummary {
        ClipSummary {
            id: ClipItemId(id),
            content_hash: format!("h-{id}"),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: text.to_owned(),
            alias: String::new(),
            ocr_text: String::new(),
            thumb_ref: None,
            source_app_name: None,
            is_favorite: false,
            pin_order: None,
            group_id: None,
            use_count: 0,
            byte_size: text.len() as u64,
            meta_json: "{}".to_owned(),
            created_at_ms: id,
            updated_at_ms: id,
            sync_uuid: String::new(),
            derived_text: None,
            has_native_formats: false,
            tags: Vec::new(),
            match_snippet: None,
        }
    }

    fn sample_vault_row(id: i64) -> VaultRowMeta {
        VaultRowMeta {
            id: VaultEntryId(id),
            title: format!("Bank-{id}"),
            username: format!("user-{id}"),
            login_url: String::new(),
            category: VaultCategory::Common,
            has_totp: false,
            note: String::new(),
            auto_submit: false,
            pinyin_index: String::new(),
            updated_at_ms: id,
        }
    }

    #[test]
    fn snapshot_read_handle_reflects_atomic_swaps_and_enforces_revocation_gate() {
        let gate = Arc::new(SnapshotRevocationGate::new());
        let epochs = gate.current_epochs();
        let mut initial = RenderSnapshot::empty();
        initial.revision = 7;
        initial.dataset_epoch = epochs.dataset;
        initial.vault_epoch = epochs.vault;
        initial.privacy_epoch = epochs.privacy;
        initial.confirmed = true;
        initial.active_tab = FilterTab::Code;
        initial.search_query = Arc::from("fn main");
        initial.clips = Arc::from([sample_clip(1, "secret-1"), sample_clip(2, "keep-2")]);
        initial.vault_rows = Arc::from([sample_vault_row(10)]);
        initial.vault_unlocked = true;

        let cell = Arc::new(ArcSwap::from_pointee(initial));
        let first_cell = Arc::new(ArcSwap::from_pointee(
            FirstScreenProjection::unconfirmed_empty(
                epochs.dataset,
                epochs.vault,
                epochs.privacy,
                cbx_domain::DataRevision(0),
            ),
        ));
        let handle = SnapshotReadHandle::new(Arc::clone(&cell), first_cell, Arc::clone(&gate));

        // Retain a stale reference before revocations happen.
        let retained_stale = handle.load_full();
        assert_eq!(retained_stale.clips.len(), 2);
        assert_eq!(retained_stale.vault_rows.len(), 1);

        // 1. Suppress deleted clip ID -> stale replay immediately drops clip 1.
        gate.suppress_clips(&[ClipItemId(1)]);
        let after_del = handle.sanitize_stale_snapshot(&retained_stale);
        assert_eq!(after_del.clips.len(), 1);
        assert_eq!(after_del.clips[0].id, ClipItemId(2));
        assert!(!gate.authorize_clip_access(ClipItemId(1), epochs.dataset, epochs.privacy));
        assert!(gate.authorize_clip_access(ClipItemId(2), epochs.dataset, epochs.privacy));

        // 2. Lock vault -> stale replay strips vault rows and blocks vault access.
        gate.bump_vault_epoch();
        let after_lock = handle.sanitize_stale_snapshot(&retained_stale);
        assert!(after_lock.vault_rows.is_empty());
        assert!(!after_lock.vault_unlocked);
        assert!(!gate.authorize_vault_access(VaultEntryId(10), epochs.dataset, epochs.vault));

        // 3. Tighten privacy -> stale replay drops all rows and becomes unconfirmed.
        gate.bump_privacy_epoch();
        let after_privacy = handle.sanitize_stale_snapshot(&retained_stale);
        assert!(after_privacy.clips.is_empty());
        assert!(!after_privacy.confirmed);
        assert!(!gate.authorize_clip_access(ClipItemId(2), epochs.dataset, epochs.privacy));

        // 4. Switch dataset -> stale replay remains empty and unauthorized.
        gate.bump_dataset_epoch();
        let after_switch = handle.sanitize_stale_snapshot(&retained_stale);
        assert!(after_switch.clips.is_empty());
        assert!(after_switch.vault_rows.is_empty());
        assert!(!after_switch.confirmed);
    }
}
