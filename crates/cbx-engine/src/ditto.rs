//! Incremental read-only Ditto SQLite importer into the encrypted [`HistoryStore`].
//!
//! The source database is read on the caller's thread; each bounded batch is applied on the
//! single-writer engine thread as its own command, so history reads and clipboard captures queued
//! during a multi-gigabyte import wait for at most one batch.

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::{
    ClipboardPayload, ClipboardXError, DittoImportRun, DittoImportStats, DittoImportStep, GroupId,
};
use cbx_storage::{
    DittoClip, DittoGroup, DittoReader, HistoryStore, ImportClipOptions, NewClipRecord,
};

use crate::actor::CoreEngineActor;
use crate::record_builder::{ClipBuildRequest, build_clip_record};
use cbx_content::isolation_bulkhead::run_isolated_parser;
use cbx_content::text_hygiene::sanitize_preview_text;

/// Most source rows applied per engine command.
pub const DITTO_IMPORT_BATCH_ROWS: usize = 64;

/// Raw payload bytes after which a batch is cut short, bounding image-heavy batches.
pub const DITTO_IMPORT_BATCH_BYTES: usize = 16 * 1024 * 1024;

/// Group reconciliation and running totals carried from one batch to the next.
#[derive(Debug, Default)]
pub struct DittoImportState {
    now_ms: i64,
    name_to_group: HashMap<String, GroupId>,
    ditto_group_map: HashMap<i64, GroupId>,
    stats: DittoImportStats,
}

impl DittoImportState {
    fn starting_now() -> Self {
        Self {
            now_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0),
            ..Self::default()
        }
    }
}

/// Reconciles Ditto groups with existing ClipboardX groups by case-insensitive name.
pub fn apply_ditto_groups(
    history: &HistoryStore,
    state: &mut DittoImportState,
    groups: Vec<DittoGroup>,
) -> Result<(), ClipboardXError> {
    state.name_to_group = history
        .taxonomy()
        .list_groups()?
        .into_iter()
        .map(|g| (g.name.to_lowercase(), g.id))
        .collect();
    for g in groups {
        let key = g.name.to_lowercase();
        let gid = if let Some(&existing_id) = state.name_to_group.get(&key) {
            existing_id
        } else {
            let ts = if g.created_at_ms > 0 {
                g.created_at_ms
            } else {
                state.now_ms
            };
            let new_id = history.taxonomy().create_group(&g.name, ts)?;
            state.name_to_group.insert(key, new_id);
            state.stats.groups_created += 1;
            new_id
        };
        state.ditto_group_map.insert(g.id, gid);
    }
    Ok(())
}

/// Inserts one batch of decoded Ditto clips, deduplicating by content hash.
pub fn apply_ditto_clips(
    history: &HistoryStore,
    state: &mut DittoImportState,
    clips: Vec<DittoClip>,
) -> Result<(), ClipboardXError> {
    for clip in clips {
        let updated_ms = if clip.updated_at_ms > 0 {
            clip.updated_at_ms
        } else {
            state.now_ms
        };
        let created_ms = if clip.created_at_ms > 0 {
            clip.created_at_ms
        } else {
            updated_ms
        };
        let mapped_group = clip
            .parent_group_id
            .and_then(|old_gid| state.ditto_group_map.get(&old_gid).copied());

        let Some(mut record) = build_ditto_clip_record(history, clip.payload, updated_ms)? else {
            state.stats.skipped_unsupported += 1;
            continue;
        };
        record.preview_text = sanitize_preview_text(&record.preview_text);

        let inserted = history.clips().import_item_with_options(
            &record,
            &ImportClipOptions {
                is_favorite: clip.is_favorite,
                pin_order: None,
                group_id: mapped_group,
                alias: &clip.alias,
                ocr_text: "",
                derived_text: None,
                tags: &[],
                created_at_ms: created_ms,
            },
        )?;
        if inserted {
            state.stats.imported_items += 1;
        } else {
            state.stats.skipped_duplicates += 1;
        }
    }
    Ok(())
}

/// Imports a whole `Ditto.db` into `history` on the calling thread, idempotently by content hash.
pub fn import_ditto_database(
    history: &HistoryStore,
    ditto_db_path: &Path,
) -> Result<DittoImportStats, ClipboardXError> {
    let mut reader = DittoReader::open(ditto_db_path)?;
    let mut state = DittoImportState::starting_now();
    apply_ditto_groups(history, &mut state, reader.take_groups())?;
    loop {
        let batch = reader.next_batch(DITTO_IMPORT_BATCH_ROWS, DITTO_IMPORT_BATCH_BYTES)?;
        if batch.rows() == 0 {
            return Ok(state.stats);
        }
        state.stats.skipped_unsupported += batch.skipped_unsupported;
        apply_ditto_clips(history, &mut state, batch.clips)?;
    }
}

/// Incremental Ditto import bound to the engine actor; see [`DittoImportRun`].
pub struct DittoImportJob {
    actor: CoreEngineActor,
    reader: DittoReader,
    state: Option<DittoImportState>,
    groups_applied: bool,
    batch_index: usize,
    committed_batches: usize,
}

impl DittoImportJob {
    pub(crate) fn open(actor: CoreEngineActor, path: &Path) -> Result<Self, ClipboardXError> {
        Ok(Self {
            actor,
            reader: DittoReader::open(path)?,
            state: Some(DittoImportState::starting_now()),
            groups_applied: false,
            batch_index: 0,
            committed_batches: 0,
        })
    }

    /// Advances one bounded batch and returns an explicit [`cbx_domain::BatchCommitStepReceipt`].
    ///
    /// A failure on batch `N` never replays previously committed batches `0..N-1`; once a batch
    /// fails or finishes, subsequent calls reject cleanly rather than re-running earlier batches.
    pub fn step_with_receipt(&mut self) -> cbx_domain::BatchCommitStepReceipt<DittoImportStep> {
        let command_id = cbx_domain::CommandId::next();
        let current_batch = self.batch_index;
        if self.state.is_none() {
            return cbx_domain::BatchCommitStepReceipt {
                batch_index: current_batch,
                committed_batches: self.committed_batches,
                outcome: cbx_domain::WriteOutcome::Rejected {
                    command_id,
                    reason: cbx_domain::WriteRejectReason::InvalidArgument(
                        "Ditto import job already terminated; refusing to replay prior batches"
                            .to_owned(),
                    ),
                },
            };
        }

        let res = self.advance();
        match res {
            Ok(DittoImportStep::Progress { processed, total }) => {
                self.batch_index += 1;
                self.committed_batches += 1;
                let rev = self.actor.current_snapshot().data_revision;
                cbx_domain::BatchCommitStepReceipt {
                    batch_index: current_batch,
                    committed_batches: self.committed_batches,
                    outcome: cbx_domain::WriteOutcome::Committed {
                        command_id,
                        data_revision: rev,
                        projection_revision: cbx_domain::ProjectionRevision(rev.0),
                        cleanup_warning: None,
                        value: DittoImportStep::Progress { processed, total },
                    },
                }
            }
            Ok(DittoImportStep::Finished(stats)) => {
                self.batch_index += 1;
                let outcome = match self.actor.rebuild_projections() {
                    Ok(proj_rev) => cbx_domain::WriteOutcome::Committed {
                        command_id,
                        data_revision: cbx_domain::DataRevision(proj_rev.0),
                        projection_revision: proj_rev,
                        cleanup_warning: None,
                        value: DittoImportStep::Finished(stats),
                    },
                    Err(err) => cbx_domain::WriteOutcome::CommittedProjectionPending {
                        command_id,
                        data_revision: self.actor.current_snapshot().data_revision,
                        pending: cbx_domain::ProjectionPendingKind::HotIndexReload,
                        error: err.to_string(),
                        cleanup_warning: None,
                        value: DittoImportStep::Finished(stats),
                    },
                };
                cbx_domain::BatchCommitStepReceipt {
                    batch_index: current_batch,
                    committed_batches: self.committed_batches,
                    outcome,
                }
            }
            Err(err) => {
                // Ensure read models reflect all previously committed batches `0..N-1`.
                if let Err(rebuild_err) = self.actor.rebuild_projections() {
                    tracing::warn!(
                        error = %rebuild_err,
                        "post-failure Ditto projection rebuild failed"
                    );
                }
                cbx_domain::BatchCommitStepReceipt {
                    batch_index: current_batch,
                    committed_batches: self.committed_batches,
                    outcome: cbx_domain::WriteOutcome::NotCommitted {
                        command_id,
                        reason: err.to_string(),
                    },
                }
            }
        }
    }

    fn advance(&mut self) -> Result<DittoImportStep, ClipboardXError> {
        let Some(mut state) = self.state.take() else {
            return Err(ClipboardXError::Storage(
                cbx_domain::StorageError::database("Ditto import already finished".to_owned()),
            ));
        };
        if self.groups_applied {
            let batch = self
                .reader
                .next_batch(DITTO_IMPORT_BATCH_ROWS, DITTO_IMPORT_BATCH_BYTES)?;
            if batch.rows() == 0 {
                return Ok(DittoImportStep::Finished(state.stats));
            }
            state.stats.skipped_unsupported += batch.skipped_unsupported;
            let clips = batch.clips;
            state = self.actor.exec(move |e| {
                apply_ditto_clips(&e.store, &mut state, clips)?;
                Ok(state)
            })?;
        } else {
            let groups = self.reader.take_groups();
            state = self.actor.exec(move |e| {
                apply_ditto_groups(&e.store, &mut state, groups)?;
                Ok(state)
            })?;
            self.groups_applied = true;
        }
        self.state = Some(state);
        let total = self.reader.total_clips();
        Ok(DittoImportStep::Progress {
            processed: total - self.reader.remaining_clips(),
            total,
        })
    }
}

impl DittoImportRun for DittoImportJob {
    fn step(&mut self) -> Result<DittoImportStep, ClipboardXError> {
        let outcome = self.advance();
        if matches!(outcome, Ok(DittoImportStep::Progress { .. })) {
            return outcome;
        }
        // Finished or stopped partway: publish whatever was committed so the hot index and UI
        // snapshots match SQLite.
        let reload = self.actor.exec(|e| e.reload_from_storage());
        match outcome {
            Ok(step) => reload.map(|()| step),
            Err(err) => Err(err),
        }
    }
}

/// Decodes a raw Win32 `CF_DIB` byte stream into `(png_bytes, width, height)` inside the
/// panic-catching parser isolation bulkhead.
pub fn convert_dib_to_png_isolated(
    dib: &[u8],
) -> Result<Option<(Vec<u8>, u32, u32)>, ClipboardXError> {
    run_isolated_parser("ditto_dib_to_png", || cbx_storage::convert_dib_to_png(dib))
}

fn build_ditto_clip_record(
    history: &HistoryStore,
    payload: ClipboardPayload,
    timestamp_ms: i64,
) -> Result<Option<NewClipRecord>, ClipboardXError> {
    Ok(build_clip_record(
        history.blobs().as_ref(),
        ClipBuildRequest {
            payload,
            native_formats: Vec::new(),
            source_app_name: Some("Ditto".to_owned()),
            source_app_id: None,
            source_window_title: None,
            timestamp_ms,
            max_item_bytes: None,
            mask_sensitive_title: false,
            optimize_images: false,
        },
    )?
    .map(|built| built.record))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use cbx_domain::{AppConfig, CapturedClipboardEvent, ClipboardPayload};
    use cbx_storage::BlobStore;
    use rusqlite::{Connection, params};

    use super::*;
    use crate::clip_ops::ingest_event;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn temp_ditto_dir(label: &str) -> Result<PathBuf, std::io::Error> {
        let dir = std::env::temp_dir().join(format!(
            "cbx_ditto_unit_{label}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn ditto_richtext_hash_aligns_with_service_ingest_for_dedup() -> TestResult {
        let dir = temp_ditto_dir("richtext_hash_align")?;
        let blobs = BlobStore::new(dir.join("blobs"))?;
        let store = HistoryStore::open(&dir.join("history.db"), Arc::new(blobs))?;

        let plain = "RichText Dedup Sample";
        let html = "<b>RichText Dedup Sample</b>";
        ingest_event(
            &store,
            CapturedClipboardEvent {
                payload: ClipboardPayload::RichText {
                    plain: plain.to_owned(),
                    html: Some(html.to_owned()),
                    rtf: None,
                },
                native_formats: Vec::new(),
                source_app_name: Some("Browser".to_owned()),
                source_app_id: None,
                source_window_title: None,
                captured_at_ms: 1_000,
            },
            &AppConfig::default(),
        )?;

        let ditto_path = dir.join("Ditto.db");
        {
            let conn = Connection::open(&ditto_path)?;
            conn.execute_batch(
                "CREATE TABLE Main (lID INTEGER PRIMARY KEY, lDate INTEGER, mText TEXT, bIsGroup INTEGER, lParentID INTEGER);
                 CREATE TABLE Data (lID INTEGER PRIMARY KEY AUTOINCREMENT, lParentID INTEGER, strClipBoardFormat TEXT, ooData BLOB);",
            )?;
            conn.execute(
                "INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID) VALUES (1, 1730000000, ?1, 0, -1)",
                params![plain],
            )?;
            let mut utf16 = Vec::new();
            for u in plain.encode_utf16() {
                utf16.extend_from_slice(&u.to_le_bytes());
            }
            utf16.extend_from_slice(&0u16.to_le_bytes());
            conn.execute(
                "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (1, 'CF_UNICODETEXT', ?1)",
                params![utf16],
            )?;
            conn.execute(
                "INSERT INTO Data (lParentID, strClipBoardFormat, ooData) VALUES (1, 'HTML Format', ?1)",
                params![html.as_bytes()],
            )?;
        }

        let stats = import_ditto_database(&store, &ditto_path)?;
        assert_eq!(stats.imported_items, 0);
        assert_eq!(stats.skipped_duplicates, 1);
        assert_eq!(store.clips().total_count()?, 1);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }
}
