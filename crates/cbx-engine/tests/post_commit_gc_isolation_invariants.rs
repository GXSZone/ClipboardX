//! Discriminating regression tests for post-commit CAS blob GC isolation, commit-boundary
//! classification, revocation-gate retention, and bounded cleanup-only retries.

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use cbx_domain::{
    AppConfig, BatchDeleteCommand, CapturedClipboardEvent, ClipItemId, ClipboardPayload,
    DeleteItemCommand, ProjectionPendingKind, StorageError, WriteOutcome, WriteRejectReason,
};
use cbx_engine::{CoreEngine, VaultService};
use cbx_storage::{
    BlobStore, HistoryStore, MAX_BLOB_CLEANUP_RETRIES, OsSecretStore, StorageFaultStage, VaultStore,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct SandboxDir {
    path: PathBuf,
}

impl SandboxDir {
    fn new(tag: &str) -> std::io::Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "cbx_post_commit_gc_{tag}_{}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SandboxDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn open_engine_with_gc_timeout(
    dir: &Path,
    gc_lock_timeout: Duration,
) -> Result<(HistoryStore, CoreEngine), Box<dyn std::error::Error>> {
    let blobs = Arc::new(BlobStore::with_lifecycle_lock_timeout(
        dir.join("blobs"),
        gc_lock_timeout,
    )?);
    let store = HistoryStore::open(&dir.join("history.db"), blobs)?;
    let secrets = Arc::new(OsSecretStore::local_file_only(dir));
    let vault = VaultService::new(VaultStore::new(dir.join("vault.db")), secrets);
    let engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    Ok((store, engine))
}

fn make_large_text(tag: &str, ts_ms: i64) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: format!("{tag}:").repeat(16_384),
        },
        native_formats: Vec::new(),
        source_app_name: Some("GcIsolationTest".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    }
}

fn count_tombstones_for_item(
    db_path: &Path,
    id: ClipItemId,
) -> Result<i64, Box<dyn std::error::Error>> {
    let conn = rusqlite::Connection::open(db_path)?;
    let sync_uuid: String = conn.query_row(
        "SELECT COALESCE(sync_uuid, '') FROM clip_items WHERE id = ?1",
        rusqlite::params![id.0],
        |r| r.get(0),
    )?;
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sync_oplog WHERE sync_uuid = ?1 AND op_kind = 'tombstone'",
        rusqlite::params![sync_uuid],
        |r| r.get(0),
    )?;
    Ok(count)
}

fn total_oplog_rows(db_path: &Path) -> Result<i64, Box<dyn std::error::Error>> {
    let conn = rusqlite::Connection::open(db_path)?;
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM sync_oplog", [], |r| r.get(0))?;
    Ok(count)
}

#[test]
fn post_commit_gc_lock_timeout_ref_query_and_unlink_failures_preserve_commitment() -> TestResult {
    let dir = SandboxDir::new("gc_fault_modes")?;
    let db_path = dir.path().join("history.db");
    let (store, mut engine) = open_engine_with_gc_timeout(dir.path(), Duration::from_millis(35))?;
    let _ = engine.set_ui_visible(true);

    // Prepare 6 large clips (3 for single delete, 3 for batch delete) and clear staging markers
    // so post-commit GC attempts actual reclamation for each one.
    let mut items = Vec::new();
    for idx in 0..6i64 {
        let id = engine
            .ingest_event(make_large_text(
                &format!("gc-mode-{idx}"),
                1_700_000_000_000 + idx * 1000,
            ))?
            .ok_or("expected large clip")?;
        let hash = store
            .clips()
            .load_item_formats(id)?
            .into_iter()
            .find_map(|f| f.blob_hash)
            .ok_or("expected CAS blob hash")?;
        store
            .blobs()
            .mark_blobs_committed(std::slice::from_ref(&hash));
        items.push((id, hash));
    }

    // --- Mode 1: Real `.gc.lock` timeout on single delete and batch delete ---
    {
        let lock_path = dir.path().join("blobs").join(".gc.lock");
        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        lock_file.try_lock()?;

        let (single_id, ref single_hash) = items[0];
        let out_single = engine.execute_delete_item(DeleteItemCommand::new(single_id));
        assert!(matches!(
            out_single,
            WriteOutcome::Committed {
                cleanup_warning: Some(_),
                ..
            }
        ));
        assert!(engine.revocation_gate().is_clip_suppressed(single_id));
        assert!(store.is_blob_cleanup_pending(single_hash));
        assert_eq!(count_tombstones_for_item(&db_path, single_id)?, 1);

        let (batch_id, ref batch_hash) = items[1];
        let out_batch =
            engine.execute_delete_items_batch(BatchDeleteCommand::new(vec![batch_id], None));
        assert!(matches!(
            out_batch,
            WriteOutcome::Committed {
                cleanup_warning: Some(_),
                ..
            }
        ));
        assert!(engine.revocation_gate().is_clip_suppressed(batch_id));
        assert!(store.is_blob_cleanup_pending(batch_hash));
        assert_eq!(count_tombstones_for_item(&db_path, batch_id)?, 1);

        drop(lock_file);
    }

    // --- Mode 2: Post-commit reference-query failure on single and batch delete ---
    {
        let fail_ref = Arc::new(AtomicBool::new(true));
        let fail_ref_cb = Arc::clone(&fail_ref);
        store.set_fault_hook(Some(Arc::new(move |stage| {
            if stage == StorageFaultStage::BeforeGcRefQuery && fail_ref_cb.load(Ordering::Acquire) {
                return Err(StorageError::database(
                    "injected post-commit gc ref query failure",
                ));
            }
            Ok(())
        })));

        let (single_id, ref single_hash) = items[2];
        let out_single = engine.execute_delete_item(DeleteItemCommand::new(single_id));
        assert!(matches!(
            out_single,
            WriteOutcome::Committed {
                cleanup_warning: Some(_),
                ..
            }
        ));
        assert!(engine.revocation_gate().is_clip_suppressed(single_id));
        assert!(store.is_blob_cleanup_pending(single_hash));
        assert_eq!(count_tombstones_for_item(&db_path, single_id)?, 1);

        let (batch_id, ref batch_hash) = items[3];
        let out_batch =
            engine.execute_delete_items_batch(BatchDeleteCommand::new(vec![batch_id], None));
        assert!(matches!(
            out_batch,
            WriteOutcome::Committed {
                cleanup_warning: Some(_),
                ..
            }
        ));
        assert!(engine.revocation_gate().is_clip_suppressed(batch_id));
        assert!(store.is_blob_cleanup_pending(batch_hash));
        assert_eq!(count_tombstones_for_item(&db_path, batch_id)?, 1);

        store.set_fault_hook(None);
    }

    // --- Mode 3: Real filesystem unlink failure on single and batch delete ---
    {
        let (single_id, ref single_hash) = items[4];
        let single_blob = dir
            .path()
            .join("blobs")
            .join(&single_hash[..2])
            .join(format!("{single_hash}.blob"));
        fs::remove_file(&single_blob)?;
        fs::create_dir_all(&single_blob)?;
        fs::write(single_blob.join("block"), b"1")?;

        let out_single = engine.execute_delete_item(DeleteItemCommand::new(single_id));
        assert!(matches!(
            out_single,
            WriteOutcome::Committed {
                cleanup_warning: Some(_),
                ..
            }
        ));
        assert!(engine.revocation_gate().is_clip_suppressed(single_id));
        assert!(store.is_blob_cleanup_pending(single_hash));
        assert_eq!(count_tombstones_for_item(&db_path, single_id)?, 1);

        let (batch_id, ref batch_hash) = items[5];
        let batch_blob = dir
            .path()
            .join("blobs")
            .join(&batch_hash[..2])
            .join(format!("{batch_hash}.blob"));
        fs::remove_file(&batch_blob)?;
        fs::create_dir_all(&batch_blob)?;
        fs::write(batch_blob.join("block"), b"1")?;

        let out_batch =
            engine.execute_delete_items_batch(BatchDeleteCommand::new(vec![batch_id], None));
        assert!(matches!(
            out_batch,
            WriteOutcome::Committed {
                cleanup_warning: Some(_),
                ..
            }
        ));
        assert!(engine.revocation_gate().is_clip_suppressed(batch_id));
        assert!(store.is_blob_cleanup_pending(batch_hash));
        assert_eq!(count_tombstones_for_item(&db_path, batch_id)?, 1);

        // Restore the two blocked paths back to regular files so retry cleanup can reclaim them.
        fs::remove_dir_all(&single_blob)?;
        fs::write(&single_blob, b"restored-orphan-1")?;
        fs::remove_dir_all(&batch_blob)?;
        fs::write(&batch_blob, b"restored-orphan-2")?;
    }

    // All deleted rows stay absent from the published snapshot.
    let snap = engine.snapshot_handle().load_full();
    assert_eq!(snap.total_clip_count, 0);
    assert!(snap.clips.is_empty());

    // Cleanup-only retry reclaims all 6 deferred blobs without writing any additional oplog rows.
    let oplog_before_retry = total_oplog_rows(&db_path)?;
    let retry_report = engine.retry_pending_blob_cleanups();
    assert_eq!(retry_report.attempted, 6);
    assert_eq!(retry_report.reclaimed, 6);
    assert_eq!(retry_report.failed, 0);
    assert_eq!(retry_report.remaining_pending, 0);
    assert_eq!(
        total_oplog_rows(&db_path)?,
        oplog_before_retry,
        "deferred GC retry must never replay business deletes or oplog rows"
    );
    for (_, hash) in &items {
        assert!(!store.blobs().exists(hash));
    }

    Ok(())
}

#[test]
fn fault_receipt_matrix_distinguishes_rejected_rollback_unknown_projection_and_combined_gc()
-> TestResult {
    let dir = SandboxDir::new("fault_matrix")?;
    let db_path = dir.path().join("history.db");
    let (store, mut engine) = open_engine_with_gc_timeout(dir.path(), Duration::from_millis(35))?;
    let _ = engine.set_ui_visible(true);

    let id_a = engine
        .ingest_event(make_large_text("matrix-a", 1_700_000_010_000))?
        .ok_or("expected clip a")?;
    let id_b = engine
        .ingest_event(make_large_text("matrix-b", 1_700_000_011_000))?
        .ok_or("expected clip b")?;
    let id_c = engine
        .ingest_event(make_large_text("matrix-c", 1_700_000_012_000))?
        .ok_or("expected clip c")?;
    for id in [id_a, id_b, id_c] {
        for fmt in store.clips().load_item_formats(id)? {
            if let Some(h) = fmt.blob_hash {
                store.blobs().mark_blobs_committed(&[h]);
            }
        }
    }

    // 1. Pre-admission rejection (version conflict) -> Rejected, no lingering suppression.
    let rejected =
        engine.execute_delete_item(DeleteItemCommand::new(id_a).with_expected_updated_at_ms(123));
    assert!(matches!(
        rejected,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::VersionConflict { .. },
            ..
        }
    ));
    assert!(!engine.revocation_gate().is_clip_suppressed(id_a));

    // 2. Confirmed in-transaction rollback -> NotCommitted, suppression lifted and item remains visible.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "CREATE TRIGGER block_delete_tx
             BEFORE UPDATE ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'confirmed_tx_rollback');
             END;",
        )?;
    }
    let rolled_back = engine.execute_delete_item(DeleteItemCommand::new(id_a));
    assert!(matches!(rolled_back, WriteOutcome::NotCommitted { .. }));
    assert!(
        !engine.revocation_gate().is_clip_suppressed(id_a),
        "confirmed rollback must lift suppression so item can be displayed again"
    );
    assert_eq!(store.clips().get_item(id_a)?.summary.id, id_a);
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch("DROP TRIGGER block_delete_tx;")?;
    }

    // 3. Uncertain commit outcome -> UnknownOutcome, suppression MUST stay active.
    store.set_fault_hook(Some(Arc::new(|stage| {
        if stage == StorageFaultStage::AtCommitBoundary {
            return Err(StorageError::commit_uncertain(
                "injected commit I/O uncertainty",
            ));
        }
        Ok(())
    })));
    let uncertain = engine.execute_delete_item(DeleteItemCommand::new(id_a));
    store.set_fault_hook(None);
    assert!(matches!(uncertain, WriteOutcome::UnknownOutcome { .. }));
    assert!(
        engine.revocation_gate().is_clip_suppressed(id_a),
        "unknown commit outcome must retain suppression until authoritative reconciliation"
    );

    // 4. Post-commit tag-refresh projection failure (GC succeeds) -> CommittedProjectionPending
    //    with cleanup_warning = None.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch("ALTER TABLE tags RENAME TO tags_disabled_for_test;")?;
    }
    let proj_only = engine.execute_delete_item(DeleteItemCommand::new(id_b));
    assert!(matches!(
        proj_only,
        WriteOutcome::CommittedProjectionPending {
            pending: ProjectionPendingKind::TagsAndEviction,
            cleanup_warning: None,
            ..
        }
    ));
    assert!(engine.revocation_gate().is_clip_suppressed(id_b));

    // 5. Simultaneous post-commit projection failure AND post-commit GC failure ->
    //    CommittedProjectionPending with cleanup_warning = Some(...).
    let lock_path = dir.path().join("blobs").join(".gc.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    lock_file.try_lock()?;
    let proj_and_gc = engine.execute_delete_item(DeleteItemCommand::new(id_c));
    drop(lock_file);
    assert!(matches!(
        proj_and_gc,
        WriteOutcome::CommittedProjectionPending {
            pending: ProjectionPendingKind::TagsAndEviction,
            cleanup_warning: Some(_),
            ..
        }
    ));
    assert!(engine.revocation_gate().is_clip_suppressed(id_c));
    assert_eq!(engine.pending_blob_cleanup_count(), 1);

    // Restore tags table and verify read-model rebuild + deferred cleanup succeed independently.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch("ALTER TABLE tags_disabled_for_test RENAME TO tags;")?;
    }
    engine.rebuild_projections_from_authority()?;
    let retry = engine.retry_pending_blob_cleanups();
    assert_eq!(retry.reclaimed, 1);
    assert_eq!(retry.remaining_pending, 0);

    Ok(())
}

#[test]
fn deferred_gc_retry_rechecks_references_deduplicates_command_id_and_caps_retries() -> TestResult {
    let dir = SandboxDir::new("reref_dedup_retry_cap")?;
    let db_path = dir.path().join("history.db");
    let (store, mut engine) = open_engine_with_gc_timeout(dir.path(), Duration::from_millis(35))?;

    // Create two distinct large clips and clear pending markers.
    let id_reref = engine
        .ingest_event(make_large_text("same-payload-reref", 1_700_000_020_000))?
        .ok_or("expected reref clip")?;
    let hash_reref = store
        .clips()
        .load_item_formats(id_reref)?
        .into_iter()
        .find_map(|f| f.blob_hash)
        .ok_or("expected reref blob")?;
    store
        .blobs()
        .mark_blobs_committed(std::slice::from_ref(&hash_reref));

    let id_orphan = engine
        .ingest_event(make_large_text("true-orphan-payload", 1_700_000_021_000))?
        .ok_or("expected orphan clip")?;
    let hash_orphan = store
        .clips()
        .load_item_formats(id_orphan)?
        .into_iter()
        .find_map(|f| f.blob_hash)
        .ok_or("expected orphan blob")?;
    store
        .blobs()
        .mark_blobs_committed(std::slice::from_ref(&hash_orphan));

    // Delete both while `.gc.lock` causes post-commit GC deferral.
    let lock_path = dir.path().join("blobs").join(".gc.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)?;
    lock_file.try_lock()?;

    let cmd_reref = DeleteItemCommand::new(id_reref);
    let out1 = engine.execute_delete_item(cmd_reref);
    assert!(matches!(
        out1,
        WriteOutcome::Committed {
            cleanup_warning: Some(_),
            ..
        }
    ));

    let cmd_orphan = DeleteItemCommand::new(id_orphan);
    let out2 = engine.execute_delete_item(cmd_orphan);
    assert!(matches!(
        out2,
        WriteOutcome::Committed {
            cleanup_warning: Some(_),
            ..
        }
    ));
    drop(lock_file);

    assert_eq!(engine.pending_blob_cleanup_count(), 2);

    // Re-ingest the exact same content as `id_reref`, re-referencing `hash_reref` before retry.
    let id_reborn = engine
        .ingest_event(make_large_text("same-payload-reref", 1_700_000_025_000))?
        .ok_or("expected re-referenced clip")?;
    let reborn_hash = store
        .clips()
        .load_item_formats(id_reborn)?
        .into_iter()
        .find_map(|f| f.blob_hash)
        .ok_or("expected reborn blob")?;
    assert_eq!(reborn_hash, hash_reref);

    // Replaying the original CommandId returns the cached receipt without duplicating oplog rows.
    let oplog_before_replay = total_oplog_rows(&db_path)?;
    let replay_out = engine.execute_delete_item(cmd_reref);
    assert_eq!(replay_out, out1);
    assert_eq!(total_oplog_rows(&db_path)?, oplog_before_replay);

    // Retrying pending GC re-verifies SQLite references: `hash_reref` survives and remains
    // readable, while `hash_orphan` is reclaimed cleanly.
    let retry = engine.retry_pending_blob_cleanups();
    assert_eq!(retry.attempted, 2);
    assert_eq!(retry.skipped_re_referenced, 1);
    assert_eq!(retry.reclaimed, 1);
    assert_eq!(retry.remaining_pending, 0);
    assert!(store.blobs().exists(&hash_reref));
    assert!(!store.blobs().get_bytes(&hash_reref)?.is_empty());
    assert!(!store.blobs().exists(&hash_orphan));

    // Retry bound verification: persistent unlink failures stop after MAX_BLOB_CLEANUP_RETRIES.
    let id_cap = engine
        .ingest_event(make_large_text("retry-cap-payload", 1_700_000_030_000))?
        .ok_or("expected retry cap clip")?;
    let hash_cap = store
        .clips()
        .load_item_formats(id_cap)?
        .into_iter()
        .find_map(|f| f.blob_hash)
        .ok_or("expected retry cap blob")?;
    store
        .blobs()
        .mark_blobs_committed(std::slice::from_ref(&hash_cap));

    store.set_fault_hook(Some(Arc::new(|stage| {
        if stage == StorageFaultStage::BeforeGcUnlink {
            return Err(StorageError::blob_io("persistent unlink permission denied"));
        }
        Ok(())
    })));
    let del_cap = engine.execute_delete_item(DeleteItemCommand::new(id_cap));
    assert!(del_cap.is_committed());
    assert!(store.is_blob_cleanup_pending(&hash_cap));

    for attempt in 1..=MAX_BLOB_CLEANUP_RETRIES {
        let r = engine.retry_pending_blob_cleanups();
        assert_eq!(r.attempted, 1);
        assert_eq!(r.failed, 1);
        if attempt < MAX_BLOB_CLEANUP_RETRIES {
            assert_eq!(r.exhausted, 0);
            assert_eq!(r.remaining_pending, 1);
            assert_eq!(
                store.pending_blob_cleanup_attempts(&hash_cap),
                Some(attempt)
            );
        } else {
            assert_eq!(r.exhausted, 1);
            assert_eq!(r.remaining_pending, 0);
            assert!(!store.is_blob_cleanup_pending(&hash_cap));
        }
    }
    store.set_fault_hook(None);

    Ok(())
}
