//! Single-item deletion write-receipt invariants covering pre-admission rejection, in-transaction
//! rollback, post-commit `list_all_tags` projection failure (`CommittedProjectionPending`),
//! bounded command deduplication, revocation suppression, and authoritative rebuild parity.

mod common;
#[path = "common/services.rs"]
mod services;

use cbx_domain::{
    AppConfig, CapturedClipboardEvent, ClipItemId, ClipboardPayload, CommandId, DatasetEpoch,
    DeleteItemCommand, FilterTab, ProjectionPendingKind, WriteOutcome, WriteRejectReason,
};
use cbx_engine::{CoreEngine, CoreEngineActor, MAX_PROJECTION_REBUILD_RETRIES};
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

fn count_tombstone_oplog(db_path: &std::path::Path) -> Result<i64, rusqlite::Error> {
    let conn = rusqlite::Connection::open(db_path)?;
    conn.query_row(
        "SELECT COUNT(*) FROM sync_oplog WHERE op_kind = 'tombstone'",
        [],
        |r| r.get(0),
    )
}

#[test]
fn counterexample_delete_commit_with_list_all_tags_failure_returns_projection_pending_and_rebuilds_cleanly()
-> TestResult {
    let dir = TempDirGuard::new("w01_delete_tags_fault")?;
    let db_path = dir.path().join("history.db");
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);

    let keep_id = engine
        .ingest_event(make_text_event("keep-me-item", 1_700_000_001_000))?
        .ok_or("expected keep_id")?;
    let tag_holder_id = engine
        .ingest_event(make_text_event("tag-holder-item", 1_700_000_001_500))?
        .ok_or("expected tag_holder_id")?;
    let victim_id = engine
        .ingest_event(make_text_event("victim-item", 1_700_000_002_000))?
        .ok_or("expected victim_id")?;
    assert_eq!(store.clips().total_count()?, 3);
    assert_eq!(count_tombstone_oplog(&db_path)?, 0);

    // Inject a BLOB value into `tags.name` linked to `tag_holder_id` so the `clip_items` tombstone
    // transaction for `victim_id` commits cleanly while the post-commit `list_all_tags()` read
    // fails with `InvalidColumnType` without touching schema or `keep_id`.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(&format!(
            "INSERT INTO tags (id, name, created_at) VALUES (99999, X'DEADBEEF', 1700000000000);
             INSERT INTO item_tags (item_id, tag_id) VALUES ({}, 99999);",
            tag_holder_id.0
        ))?;
    }

    let cmd_id = CommandId::next();
    let cmd = DeleteItemCommand {
        command_id: cmd_id,
        expected_dataset_epoch: Some(engine.snapshot_handle().load_full().dataset_epoch),
        id: victim_id,
        expected_updated_at_ms: None,
    };
    let outcome = engine.execute_delete_item(cmd);
    match &outcome {
        WriteOutcome::CommittedProjectionPending {
            command_id,
            pending,
            value,
            ..
        } => {
            assert_eq!(*command_id, cmd_id);
            assert_eq!(*pending, ProjectionPendingKind::TagsAndEviction);
            assert_eq!(value.deleted_id, victim_id);
        }
        other => {
            return Err(format!("expected CommittedProjectionPending, got {other:?}").into());
        }
    }

    // Authoritative SQLite committed exactly once and recorded exactly one tombstone oplog entry.
    assert_eq!(store.clips().total_count()?, 2);
    assert!(store.clips().get_item(victim_id).is_err());
    assert!(store.clips().get_item(keep_id).is_ok());
    assert_eq!(count_tombstone_oplog(&db_path)?, 1);

    // Replaying the same CommandId must return the cached receipt without executing a second delete.
    let replay = engine.execute_delete_item(cmd);
    assert_eq!(replay, outcome);
    assert_eq!(count_tombstone_oplog(&db_path)?, 1);

    // Neither live render snapshot nor bounded first-screen projection may resurrect `victim_id`.
    let snap = engine.snapshot_handle().load_full();
    let first = engine.snapshot_handle().load_first_screen();
    assert!(!snap.clips.iter().any(|c| c.id == victim_id));
    assert!(!first.clips.iter().any(|c| c.id == victim_id));
    assert!(engine.projection_health().pending_rebuild);

    // Repeated rebuild failures enter diagnosable degraded mode rather than looping indefinitely.
    for _ in 0..MAX_PROJECTION_REBUILD_RETRIES {
        let _ = engine.rebuild_projections_from_authority();
    }
    assert!(engine.projection_health().degraded);

    // Remove the injected bad tag row and rebuild derived projections from authoritative SQLite.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "DELETE FROM item_tags WHERE tag_id = 99999; DELETE FROM tags WHERE id = 99999;",
        )?;
    }
    let rebuilt_rev = engine.rebuild_projections_from_authority()?;
    assert!(rebuilt_rev.0 >= 1);
    assert!(!engine.projection_health().pending_rebuild);
    assert!(!engine.projection_health().degraded);
    engine.verify_hot_index_matches_sqlite()?;

    // Fresh cold reopen matches the rebuilt in-memory view 100%.
    drop(engine);
    let (reopened_store, reopened_vault) = open_services(dir.path())?;
    let reopened = CoreEngine::new(reopened_store, reopened_vault, AppConfig::default())?;
    let reopened_snap = reopened.snapshot_handle().load_full();
    assert_eq!(reopened_snap.clips.len(), 2);
    assert!(reopened_snap.clips.iter().any(|c| c.id == keep_id));
    assert!(reopened_snap.clips.iter().any(|c| c.id == tag_holder_id));
    assert!(!reopened_snap.clips.iter().any(|c| c.id == victim_id));
    assert_eq!(reopened_snap.active_tab, FilterTab::All);
    Ok(())
}

#[test]
fn counterexample_delete_rejections_and_in_transaction_rollback_never_report_committed()
-> TestResult {
    let dir = TempDirGuard::new("w01_delete_reject_rollback")?;
    let db_path = dir.path().join("history.db");
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);

    let id = engine
        .ingest_event(make_text_event("protected-by-checks", 1_700_000_005_000))?
        .ok_or("expected id")?;
    let actual_updated = store.clips().get_item(id)?.summary.updated_at_ms;
    let live_ds = engine.snapshot_handle().load_full().dataset_epoch;

    // 1. Pre-admission dataset epoch mismatch -> Rejected.
    let bad_epoch = engine.execute_delete_item(
        DeleteItemCommand::new(id).with_dataset_epoch(DatasetEpoch(live_ds.0 + 99)),
    );
    assert!(matches!(
        bad_epoch,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::DatasetEpochMismatch { .. },
            ..
        }
    ));

    // 2. Optimistic updated_at precondition mismatch -> Rejected, 0 oplog changes.
    let bad_ver = engine.execute_delete_item(
        DeleteItemCommand::new(id).with_expected_updated_at_ms(actual_updated - 1),
    );
    assert!(matches!(
        bad_ver,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::VersionConflict { .. },
            ..
        }
    ));

    // 3. Non-existent clip ID -> Rejected(NotFound).
    let missing = engine.execute_delete_item(DeleteItemCommand::new(ClipItemId(999_999)));
    assert!(matches!(
        missing,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::NotFound,
            ..
        }
    ));
    assert_eq!(store.clips().total_count()?, 1);
    assert_eq!(count_tombstone_oplog(&db_path)?, 0);

    // 4. In-transaction SQLite rollback via trigger -> NotCommitted, suppression lifted cleanly.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "CREATE TRIGGER block_tombstone_test
             BEFORE UPDATE ON clip_items
             WHEN NEW.lifecycle_state = 'tombstone'
             BEGIN
                 SELECT RAISE(ABORT, 'injected_delete_rollback');
             END;",
        )?;
    }
    let rolled_back = engine.execute_delete_item(DeleteItemCommand::new(id));
    assert!(
        matches!(rolled_back, WriteOutcome::NotCommitted { .. }),
        "expected NotCommitted on trigger rollback, got {rolled_back:?}"
    );
    assert_eq!(store.clips().total_count()?, 1);
    assert_eq!(count_tombstone_oplog(&db_path)?, 0);
    assert!(
        engine
            .snapshot_handle()
            .load_full()
            .clips
            .iter()
            .any(|c| c.id == id),
        "rolled-back delete must lift temporary suppression so the item stays visible"
    );

    // 5. Remove trigger and confirm normal Committed receipt succeeds.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch("DROP TRIGGER block_tombstone_test;")?;
    }
    let committed = engine.execute_delete_item(
        DeleteItemCommand::new(id)
            .with_dataset_epoch(live_ds)
            .with_expected_updated_at_ms(actual_updated),
    );
    assert!(matches!(committed, WriteOutcome::Committed { .. }));
    assert_eq!(store.clips().total_count()?, 0);
    assert_eq!(count_tombstone_oplog(&db_path)?, 1);

    // 6. Closed actor returns Rejected(EngineClosed).
    let actor = CoreEngineActor::spawn(engine)?;
    actor.shutdown();
    let after_close = actor.execute_delete_item(DeleteItemCommand::new(id));
    assert!(matches!(
        after_close,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::EngineClosed,
            ..
        }
    ));
    Ok(())
}
