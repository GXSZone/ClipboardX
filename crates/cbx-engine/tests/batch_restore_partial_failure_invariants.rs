//! Partitioned batch undo restoration invariants verifying mutually exclusive per-item accounting
//! for partial failures (items 1, 6, 10, and full success), newer-version protection, read-error
//! non-conflation, already-restored reconciliation, dropped receipts, projection-pending rebuilds,
//! and remaining-item retry without duplicating completed writes.

mod common;
#[path = "common/services.rs"]
mod services;

use cbx_domain::{
    AppConfig, BatchDeleteCommand, CapturedClipboardEvent, ClipboardPayload, CommandId,
    DeletedClipSnapshot, NewFormatRecord, RestoreDeletedBatchCommand, RestoreItemStatus,
    UndoCaptureBudget, WriteOutcome,
};
use cbx_engine::CoreEngine;
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_text_event(text: &str, ts_ms: i64) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        native_formats: Vec::new(),
        source_app_name: Some("Editor".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    }
}

fn delete_ten_items(
    engine: &mut CoreEngine,
    prefix: &str,
) -> Result<(cbx_domain::DatasetEpoch, Vec<DeletedClipSnapshot>), Box<dyn std::error::Error>> {
    let ds = engine.snapshot_handle().load_full().dataset_epoch;
    let mut ids = Vec::new();
    for i in 1..=10 {
        let id = engine
            .ingest_event(make_text_event(
                &format!("{prefix}-item-{i:02}"),
                1_700_000_000_000 + i * 1_000,
            ))?
            .ok_or("expected clip id")?;
        ids.push(id);
    }
    let del = engine.execute_delete_items_batch(
        BatchDeleteCommand::new(
            ids,
            Some(UndoCaptureBudget {
                max_items: 16,
                max_single_blob_bytes: 1024 * 1024,
                max_total_blob_bytes: 4 * 1024 * 1024,
            }),
        )
        .with_dataset_epoch(ds),
    );
    let (deleted, snaps) = del.into_value().ok_or("expected delete value")?;
    assert_eq!(deleted, 10);
    assert_eq!(snaps.len(), 10);
    Ok((ds, snaps))
}

fn inject_missing_blob_fault(snap: &mut DeletedClipSnapshot) {
    snap.formats.push(NewFormatRecord::canonical_blob(
        "image/png",
        "deadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_owned(),
        4096,
    ));
}

/// Ten-item batch restore failing at positions 1, 6, 10, plus full 10/10 success, verifying
/// mutually exclusive and exhaustive `(restored, failed, not_executed)` sets and clean retry of
/// only the remaining items.
#[test]
fn ten_item_failures_at_1_6_10_and_full_success_report_mutually_exclusive_sets() -> TestResult {
    // 1. Failure at item #1 (index 0): 0 restored -> NotCommitted with explicit 0/1/9 breakdown.
    {
        let dir = TempDirGuard::new("batch_restore_fail_1")?;
        let (store, vault) = open_services(dir.path())?;
        let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
        let _ = engine.set_ui_visible(true);
        let (ds, mut snaps) = delete_ten_items(&mut engine, "f1")?;
        let orig_first_formats = snaps[0].formats.clone();
        inject_missing_blob_fault(&mut snaps[0]);

        let out = engine.execute_restore_deleted_batch(
            RestoreDeletedBatchCommand::new(snaps.clone()).with_dataset_epoch(ds),
        );
        match &out {
            WriteOutcome::NotCommitted { reason, .. } => {
                assert!(reason.contains("0 restored, 1 failed, 9 not_executed"));
            }
            other => {
                return Err(format!("expected NotCommitted on item 1 fail, got {other:?}").into());
            }
        }
        assert_eq!(store.clips().total_count()?, 0);

        // Fix item #1 and retry the retained batch -> all 10 restore cleanly.
        snaps[0].formats = orig_first_formats;
        let retry = engine.execute_restore_deleted_batch(
            RestoreDeletedBatchCommand::new(snaps).with_dataset_epoch(ds),
        );
        let rep = retry.into_value().ok_or("expected retry commit")?;
        assert_eq!(rep.total_accounted(), 10);
        assert_eq!(rep.restored_count, 10);
        assert_eq!(rep.failed_count, 0);
        assert_eq!(rep.not_executed_count, 0);
        assert_eq!(store.clips().total_count()?, 10);
    }

    // 2. Failure at item #6 (index 5): 5 restored, 1 failed, 4 not_executed (mutually exclusive).
    {
        let dir = TempDirGuard::new("batch_restore_fail_6")?;
        let (store, vault) = open_services(dir.path())?;
        let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
        let _ = engine.set_ui_visible(true);
        let (ds, mut snaps) = delete_ten_items(&mut engine, "f6")?;
        let orig_6_formats = snaps[5].formats.clone();
        inject_missing_blob_fault(&mut snaps[5]);

        let out = engine.execute_restore_deleted_batch(
            RestoreDeletedBatchCommand::new(snaps.clone()).with_dataset_epoch(ds),
        );
        let rep = out
            .into_value()
            .ok_or("expected partitioned commit for prefix")?;
        assert_eq!(rep.total_accounted(), 10);
        assert_eq!(rep.restored_count, 5);
        assert_eq!(rep.failed_count, 1);
        assert_eq!(rep.not_executed_count, 4);
        assert!(rep.has_failures());
        assert_eq!(rep.remaining_indices(), vec![5, 6, 7, 8, 9]);
        assert_eq!(store.clips().total_count()?, 5);

        // Retry only the remaining 5 items after repairing item #6.
        snaps[5].formats = orig_6_formats;
        let remaining: Vec<_> = rep
            .remaining_indices()
            .into_iter()
            .map(|i| snaps[i].clone())
            .collect();
        let retry = engine.execute_restore_deleted_batch(
            RestoreDeletedBatchCommand::new(remaining).with_dataset_epoch(ds),
        );
        let retry_rep = retry
            .into_value()
            .ok_or("expected remaining retry commit")?;
        assert_eq!(retry_rep.restored_count, 5);
        assert_eq!(retry_rep.failed_count, 0);
        assert_eq!(retry_rep.not_executed_count, 0);
        assert_eq!(store.clips().total_count()?, 10);
    }

    // 3. Failure at item #10 (index 9): 9 restored, 1 failed, 0 not_executed.
    {
        let dir = TempDirGuard::new("batch_restore_fail_10")?;
        let (store, vault) = open_services(dir.path())?;
        let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
        let _ = engine.set_ui_visible(true);
        let (ds, mut snaps) = delete_ten_items(&mut engine, "f10")?;
        inject_missing_blob_fault(&mut snaps[9]);

        let out = engine.execute_restore_deleted_batch(
            RestoreDeletedBatchCommand::new(snaps).with_dataset_epoch(ds),
        );
        let rep = out
            .into_value()
            .ok_or("expected commit for 9-item prefix")?;
        assert_eq!(rep.total_accounted(), 10);
        assert_eq!(rep.restored_count, 9);
        assert_eq!(rep.failed_count, 1);
        assert_eq!(rep.not_executed_count, 0);
        assert_eq!(rep.remaining_indices(), vec![9]);
        assert_eq!(store.clips().total_count()?, 9);
    }
    Ok(())
}

/// Mixed batch containing a newer active version, an item already restored by another operation,
/// a valid restorable item, a SQLite read failure (must NOT be treated as absent!), and a trailing
/// eligible item.
#[test]
fn newer_version_already_restored_and_read_error_are_distinctly_classified() -> TestResult {
    let dir = TempDirGuard::new("batch_restore_mixed_conditions")?;
    let db_path = dir.path().join("history.db");
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);
    let ds = engine.snapshot_handle().load_full().dataset_epoch;

    let mut ids = Vec::new();
    for i in 1..=5 {
        let id = engine
            .ingest_event(make_text_event(
                &format!("batch-restore-row-{i}"),
                1_700_000_010_000 + i * 1_000,
            ))?
            .ok_or("expected id")?;
        ids.push(id);
    }
    let del = engine.execute_delete_items_batch(
        BatchDeleteCommand::new(
            ids.clone(),
            Some(UndoCaptureBudget {
                max_items: 16,
                max_single_blob_bytes: 1024 * 1024,
                max_total_blob_bytes: 4 * 1024 * 1024,
            }),
        )
        .with_dataset_epoch(ds),
    );
    let (_, snaps) = del.into_value().ok_or("expected delete value")?;
    assert_eq!(snaps.len(), 5);

    // Item 0: restored externally AND updated to a strictly newer version -> must NOT overwrite.
    let _ = engine.restore_deleted_item(&snaps[0])?;
    let newer_text = "BATCH-RESTORE-NEWER-VERSION-MUST-SURVIVE";
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute(
            "UPDATE clip_items SET search_text = ?1, preview_text = ?1, updated_at = updated_at + 9999 WHERE id = ?2",
            rusqlite::params![newer_text, snaps[0].item.summary.id.0],
        )?;
    }

    // Item 1: already restored by another operation at the same timestamp -> AlreadyRestored.
    let _ = engine.restore_deleted_item(&snaps[1])?;

    // Item 2: eligible deleted item -> Restored normally.
    // Item 3: simulate database read error during verification by dropping `clip_items`? No,
    // use a missing blob failure OR inject read error via a corrupted view/trigger on SELECT?
    // To inject a real SQLite read error ONLY on item 3's lookup, set an invalid type in
    // `updated_at` (TEXT instead of INTEGER) on an active row matching item 3's content_hash!
    // `r.get::<_, i64>(1)` will fail with `FromSqlConversionFailure` during `lookup_active_item_for_restore`!
    let _ = engine.restore_deleted_item(&snaps[3])?;
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute(
            "UPDATE clip_items SET updated_at = 'corrupted_read_error' WHERE id = ?1",
            rusqlite::params![snaps[3].item.summary.id.0],
        )?;
    }

    let out = engine.execute_restore_deleted_batch(
        RestoreDeletedBatchCommand::new(snaps.clone()).with_dataset_epoch(ds),
    );
    let rep = out.into_value().ok_or("expected partitioned report")?;
    assert_eq!(rep.total_accounted(), 5);
    assert!(matches!(
        rep.items[0].status,
        RestoreItemStatus::SkippedNewerVersion { .. }
    ));
    assert!(matches!(
        rep.items[1].status,
        RestoreItemStatus::AlreadyRestored { .. }
    ));
    assert!(matches!(
        rep.items[2].status,
        RestoreItemStatus::Restored { .. }
    ));
    assert!(
        matches!(rep.items[3].status, RestoreItemStatus::Failed { .. }),
        "read error on item 3 must be recorded as Failed and NEVER treated as absent: {:?}",
        rep.items[3].status
    );
    assert_eq!(rep.items[4].status, RestoreItemStatus::NotExecuted);
    assert_eq!(rep.remaining_indices(), vec![3, 4]);

    // Confirm item 0's newer version survived completely untouched.
    let live_0 = store.clips().get_item(snaps[0].item.summary.id)?;
    assert_eq!(live_0.full_text, newer_text);

    // Repair item 3's read error (restore valid timestamp + delete so it's cleanly restorable)
    // and retry only the remaining indices [3, 4]; completed items [0, 1, 2] are never re-executed.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute(
            "UPDATE clip_items SET updated_at = ?1, lifecycle_state = 'tombstone' WHERE id = ?2",
            rusqlite::params![
                snaps[3].item.summary.updated_at_ms,
                snaps[3].item.summary.id.0
            ],
        )?;
    }
    let remaining: Vec<_> = rep
        .remaining_indices()
        .into_iter()
        .map(|i| snaps[i].clone())
        .collect();
    let retry = engine.execute_restore_deleted_batch(
        RestoreDeletedBatchCommand::new(remaining).with_dataset_epoch(ds),
    );
    let retry_rep = retry.into_value().ok_or("expected retry commit")?;
    assert_eq!(retry_rep.restored_count, 2);
    assert_eq!(retry_rep.failed_count, 0);
    assert_eq!(retry_rep.not_executed_count, 0);
    assert_eq!(store.clips().total_count()?, 5);
    Ok(())
}

/// Dropped receipt (resubmission with a new CommandId or same CommandId), post-commit projection
/// rebuild failure, and duplicate undo retries reconcile against authoritative SQLite facts
/// without duplicating already-committed restores.
#[test]
fn dropped_receipt_projection_failure_and_duplicate_undo_reconcile_idempotently() -> TestResult {
    let dir = TempDirGuard::new("batch_restore_reconcile")?;
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);
    let (ds, snaps) = delete_ten_items(&mut engine, "c")?;

    // 1. Simulate first restore committing 5 items, then caller loses the receipt and submits the
    //    full 10-item batch again under a NEW CommandId (worst-case dropped receipt + retry).
    let first_half_cmd =
        RestoreDeletedBatchCommand::new(snaps[..5].to_vec()).with_dataset_epoch(ds);
    let first_half_cid = first_half_cmd.command_id;
    let first_out = engine.execute_restore_deleted_batch(first_half_cmd.clone());
    assert!(first_out.is_committed());
    assert_eq!(store.clips().total_count()?, 5);

    // Repeating with the exact SAME CommandId hits deduplication with zero extra oplog rows.
    let oplog_before_dup = store.sync_oplog().list_sync_oplog_since(0, 1000)?.len();
    let dup_same_cid = engine.execute_restore_deleted_batch(first_half_cmd);
    assert_eq!(dup_same_cid.command_id(), first_half_cid);
    assert_eq!(
        store.sync_oplog().list_sync_oplog_since(0, 1000)?.len(),
        oplog_before_dup
    );

    // Resubmitting all 10 items under a fresh CommandId reconciles items 0..5 as AlreadyRestored
    // (zero duplicate writes) and restores only remaining items 5..10.
    let mut reconcile_cmd = RestoreDeletedBatchCommand::new(snaps).with_dataset_epoch(ds);
    reconcile_cmd.command_id = CommandId::next();
    let rec_out = engine.execute_restore_deleted_batch(reconcile_cmd);
    let rec_rep = rec_out.into_value().ok_or("expected reconcile commit")?;
    assert_eq!(rec_rep.total_accounted(), 10);
    assert_eq!(rec_rep.already_restored_count, 5);
    assert_eq!(rec_rep.restored_count, 5);
    assert_eq!(rec_rep.failed_count, 0);
    assert_eq!(rec_rep.not_executed_count, 0);
    assert_eq!(store.clips().total_count()?, 10);
    engine.verify_hot_index_matches_sqlite()?;

    // 2. Post-commit projection failure separates projection pending from business restore failure.
    let (ds2, snaps2) = delete_ten_items(&mut engine, "proj")?;
    let mut cmd_proj =
        RestoreDeletedBatchCommand::new(snaps2[..2].to_vec()).with_dataset_epoch(ds2);
    cmd_proj.command_id = CommandId::next();
    // Inject tag-refresh projection fault after commit.
    let raw = rusqlite::Connection::open(dir.path().join("history.db"))?;
    raw.execute_batch("ALTER TABLE tags RENAME TO tags_hidden;")?;
    let proj_out = engine.execute_restore_deleted_batch(cmd_proj);
    assert!(
        proj_out.needs_projection_rebuild(),
        "tag refresh fault after restore commit must return CommittedProjectionPending, got {proj_out:?}"
    );
    let proj_rep = proj_out
        .value()
        .ok_or("expected report on pending projection")?;
    assert_eq!(proj_rep.restored_count, 2);
    assert!(!proj_rep.has_failures());

    // Restore table and rebuild projections without re-executing business restore.
    raw.execute_batch("ALTER TABLE tags_hidden RENAME TO tags;")?;
    let _proj_rev = engine.rebuild_projections_from_authority()?;
    assert!(!engine.projection_health().pending_rebuild);
    assert_eq!(store.clips().total_count()?, 12);
    Ok(())
}
