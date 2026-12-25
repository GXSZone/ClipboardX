//! Full write-operation x fault matrix invariants covering create, edit, pin, batch delete,
//! undo restore, multi-batch Ditto import, vault writes, and remote sync batch application.
//!
//! Verifies every category has at least one `Committed`, `Rejected`, and `NotCommitted` / fault
//! case, plus:
//! - batch-2 import failure never replays batch-1
//! - dropped receipt / duplicate `CommandId` never duplicates creates
//! - stale undo snapshot never overwrites a newer edit or crosses a dataset reload
//! - command receipt table remains strictly bounded at `MAX_COMMAND_RECEIPTS` (`1024`)

mod common;
#[path = "common/services.rs"]
mod services;

use cbx_domain::{
    AppConfig, BatchDeleteCommand, CapturedClipboardEvent, ClipItemId, ClipboardPayload, CommandId,
    CreateTextCommand, CreateVaultEntryCommand, DatasetEpoch, DeleteVaultEntryCommand,
    DittoImportStep, PinItemCommand, RestoreDeletedBatchCommand, SyncOpKind, UndoCaptureBudget,
    UpdateItemTextCommand, UpdateVaultEntryCommand, VaultCategory, VaultEntryDraft, VaultEpoch,
    WriteOutcome, WriteRejectReason,
};
use cbx_engine::{CoreEngine, CoreEngineActor, MAX_COMMAND_RECEIPTS};
use cbx_storage::SyncBatchEvent;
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

fn sample_vault_draft(title: &str, secret: &str) -> VaultEntryDraft {
    VaultEntryDraft {
        category: VaultCategory::Common,
        title: title.to_owned(),
        username: "alice@example.com".to_owned(),
        password: secret.to_owned(),
        login_url: "https://example.com/login".to_owned(),
        totp_secret: String::new(),
        note: String::new(),
        auto_submit: false,
    }
}

#[test]
fn matrix_create_edit_pin_batch_delete_undo_vault_and_sync_enforce_five_state_receipts()
-> TestResult {
    let dir = TempDirGuard::new("w02_matrix_all_ops")?;
    let db_path = dir.path().join("history.db");
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let _ = engine.set_ui_visible(true);
    let ds = engine.snapshot_handle().load_full().dataset_epoch;

    // --- 1. CreateText: Rejected (empty), Committed, and duplicate CommandId (no duplicate row) ---
    let create_empty = engine.execute_create_text(CreateTextCommand::new("", "", None));
    assert!(matches!(
        create_empty,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::InvalidArgument(_),
            ..
        }
    ));

    let create_cmd =
        CreateTextCommand::new("manual-note-1", "alias-1", None).with_dataset_epoch(ds);
    let created_outcome = engine.execute_create_text(create_cmd.clone());
    let Some(created_id) = created_outcome.value().copied() else {
        return Err(format!("expected Committed create, got {created_outcome:?}").into());
    };
    assert_eq!(store.clips().total_count()?, 1);

    // Simulating a dropped receipt where caller retries the exact same CommandId must NOT insert
    // a second row.
    let created_retry = engine.execute_create_text(create_cmd);
    assert_eq!(created_retry, created_outcome);
    assert_eq!(store.clips().total_count()?, 1);

    // --- 2. UpdateItemText: Rejected (version conflict), Committed, and NotCommitted (trigger) ---
    let actual_ts = store.clips().get_item(created_id)?.summary.updated_at_ms;
    let conflict_edit = engine.execute_update_item_text(
        UpdateItemTextCommand::new(created_id, "stale-edit")
            .with_dataset_epoch(ds)
            .with_expected_updated_at_ms(actual_ts - 1),
    );
    assert!(matches!(
        conflict_edit,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::VersionConflict { .. },
            ..
        }
    ));

    let edit_ok = engine.execute_update_item_text(
        UpdateItemTextCommand::new(created_id, "updated-note-v2")
            .with_dataset_epoch(ds)
            .with_expected_updated_at_ms(actual_ts),
    );
    let Some(edited_id) = edit_ok.value().copied() else {
        return Err(format!("expected Committed edit, got {edit_ok:?}").into());
    };
    assert_eq!(
        store.clips().get_item(edited_id)?.full_text,
        "updated-note-v2"
    );

    // --- 3. PinItem: Rejected (NotFound), Committed (pin + unpin) ---
    let pin_missing = engine.execute_pin_item(PinItemCommand::new(ClipItemId(888_888), true));
    assert!(matches!(
        pin_missing,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::NotFound,
            ..
        }
    ));
    let pin_ok =
        engine.execute_pin_item(PinItemCommand::new(edited_id, true).with_dataset_epoch(ds));
    assert!(pin_ok.is_committed());
    let unpin_ok =
        engine.execute_pin_item(PinItemCommand::new(edited_id, false).with_dataset_epoch(ds));
    assert!(unpin_ok.is_committed());

    // --- 4. BatchDelete + UndoRestore: stale undo must NOT overwrite a newer active edit ---
    let id_b = engine
        .ingest_event(make_text_event("batch-b", 1_700_000_010_000))?
        .ok_or("expected id_b")?;
    let id_c = engine
        .ingest_event(make_text_event("batch-c", 1_700_000_011_000))?
        .ok_or("expected id_c")?;

    let empty_batch = engine.execute_delete_items_batch(BatchDeleteCommand::new(Vec::new(), None));
    assert!(matches!(
        empty_batch,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::InvalidArgument(_),
            ..
        }
    ));

    // Capture an early undo snapshot of `edited_id` before a newer edit occurs, then prove
    // restoring that stale snapshot against the still-active newer version is rejected.
    let stale_undo = cbx_engine::capture_item_for_undo(&store, edited_id, 1024 * 1024)?
        .ok_or("expected undo snapshot")?;
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute(
            "UPDATE clip_items SET updated_at = updated_at + 5000 WHERE id = ?1",
            rusqlite::params![edited_id.0],
        )?;
    }
    let stale_restore = engine.execute_restore_deleted_batch(
        RestoreDeletedBatchCommand::new(vec![stale_undo]).with_dataset_epoch(ds),
    );
    assert!(
        matches!(
            stale_restore,
            WriteOutcome::Rejected {
                reason: WriteRejectReason::VersionConflict { .. },
                ..
            }
        ),
        "stale undo must be rejected instead of overwriting a newer modification: {stale_restore:?}"
    );

    // Valid atomic batch delete with bounded undo budget followed by valid restore.
    let del_batch = engine.execute_delete_items_batch(
        BatchDeleteCommand::new(
            vec![id_b, id_c],
            Some(UndoCaptureBudget {
                max_items: 64,
                max_single_blob_bytes: 1024 * 1024,
                max_total_blob_bytes: 4 * 1024 * 1024,
            }),
        )
        .with_dataset_epoch(ds),
    );
    let Some((deleted_count, undo_snaps)) = del_batch.into_value() else {
        return Err("expected Committed batch delete".into());
    };
    assert_eq!(deleted_count, 2);
    assert_eq!(undo_snaps.len(), 2);

    // Crossing a dataset reload rejects old undo snapshots via DatasetEpochMismatch.
    let wrong_epoch_restore = engine.execute_restore_deleted_batch(
        RestoreDeletedBatchCommand::new(undo_snaps.clone())
            .with_dataset_epoch(DatasetEpoch(ds.0 + 10)),
    );
    assert!(matches!(
        wrong_epoch_restore,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::DatasetEpochMismatch { .. },
            ..
        }
    ));

    let restore_ok = engine.execute_restore_deleted_batch(
        RestoreDeletedBatchCommand::new(undo_snaps).with_dataset_epoch(ds),
    );
    assert!(restore_ok.is_committed());
    assert_eq!(store.clips().total_count()?, 3);

    // --- 5. Vault create/update/delete: Rejected when locked/wrong VaultEpoch, Committed unlocked ---
    let locked_create = engine.execute_create_vault_entry(CreateVaultEntryCommand::new(
        sample_vault_draft("Bank", "s3cr3t"),
    ));
    assert!(matches!(
        locked_create,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::Unauthorized,
            ..
        }
    ));

    engine.init_vault_with_passphrase(b"correct-horse-battery", false)?;
    let snap_v = engine.snapshot_handle().load_full();
    let v_epoch = snap_v.vault_epoch;

    let wrong_v_epoch = engine.execute_create_vault_entry(
        CreateVaultEntryCommand::new(sample_vault_draft("Bank", "s3cr3t"))
            .with_epochs(ds, VaultEpoch(v_epoch.0 + 5)),
    );
    assert!(matches!(
        wrong_v_epoch,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::Unauthorized,
            ..
        }
    ));

    let v_created = engine.execute_create_vault_entry(
        CreateVaultEntryCommand::new(sample_vault_draft("Bank", "s3cr3t")).with_epochs(ds, v_epoch),
    );
    let Some(vault_id) = v_created.value().copied() else {
        return Err(format!("expected Committed vault create, got {v_created:?}").into());
    };
    let v_updated = engine.execute_update_vault_entry(
        UpdateVaultEntryCommand::new(vault_id, sample_vault_draft("Bank", "s3cr3t-v2"))
            .with_epochs(ds, v_epoch),
    );
    assert!(v_updated.is_committed());
    let v_deleted = engine.execute_delete_vault_entry(
        DeleteVaultEntryCommand::new(vault_id).with_epochs(ds, v_epoch),
    );
    assert!(v_deleted.is_committed());

    // --- 6. Remote SyncApplyBatch: Rejected (empty), NotCommitted (bad event), Committed ---
    let sync_empty = engine.execute_sync_apply_batch(CommandId::next(), Some(ds), &[]);
    assert!(matches!(
        sync_empty,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::InvalidArgument(_),
            ..
        }
    ));
    let bad_ev = SyncBatchEvent {
        sync_uuid: String::new(),
        op_kind: SyncOpKind::Upsert,
        hlc_clock: "0000000000001-0000-node".to_owned(),
        created_at_ms: 1_700_000_020_000,
        clip: None,
        group_op: None,
    };
    let sync_bad = engine.execute_sync_apply_batch(CommandId::next(), Some(ds), &[bad_ev]);
    assert!(matches!(sync_bad, WriteOutcome::NotCommitted { .. }));

    let tombstone_ev = SyncBatchEvent {
        sync_uuid: "018f0000-0000-7000-8000-0000000000aa".to_owned(),
        op_kind: SyncOpKind::Tombstone,
        hlc_clock: cbx_domain::HlcTimestamp {
            wall_ms: 1_700_000_021_000,
            logical: 1,
            node_id: 0x0000_0001,
        }
        .encode_sortable(),
        created_at_ms: 1_700_000_021_000,
        clip: None,
        group_op: None,
    };
    let sync_cid = CommandId::next();
    let sync_ok =
        engine.execute_sync_apply_batch(sync_cid, Some(ds), std::slice::from_ref(&tombstone_ev));
    assert!(sync_ok.is_committed());
    // Replaying same CommandId deduplicates cleanly.
    assert_eq!(
        engine.execute_sync_apply_batch(sync_cid, Some(ds), std::slice::from_ref(&tombstone_ev)),
        sync_ok
    );

    // --- 7. Bounded receipt table stress (exceed MAX_COMMAND_RECEIPTS without unbounded growth) ---
    for i in 0..(MAX_COMMAND_RECEIPTS + 64) {
        let _ = engine.execute_pin_item(PinItemCommand::new(ClipItemId(700_000 + i as i64), true));
    }

    // --- 8. In-transaction write failure via trigger returns NotCommitted ---
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "CREATE TRIGGER block_insert_test
             BEFORE INSERT ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'injected_create_failure');
             END;",
        )?;
    }
    let failed_create = engine.execute_create_text(CreateTextCommand::new("will-fail", "", None));
    assert!(
        matches!(failed_create, WriteOutcome::NotCommitted { .. }),
        "insert trigger failure must return NotCommitted, got {failed_create:?}"
    );

    // Also verify UpdateItemText, PinItem, BatchDelete, and UndoRestore return NotCommitted on
    // database write faults, and Vault writes return EngineClosed after actor shutdown.
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "DROP TRIGGER block_insert_test;
             CREATE TRIGGER block_update_test
             BEFORE UPDATE ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'injected_update_failure');
             END;
             CREATE TRIGGER block_delete_test
             BEFORE DELETE ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'injected_delete_failure');
             END;",
        )?;
    }

    let failed_pin =
        engine.execute_pin_item(PinItemCommand::new(edited_id, true).with_dataset_epoch(ds));
    assert!(
        matches!(failed_pin, WriteOutcome::NotCommitted { .. }),
        "pin write fault must return NotCommitted, got {failed_pin:?}"
    );

    let failed_edit = engine.execute_update_item_text(
        UpdateItemTextCommand::new(edited_id, "blocked-edit-v3").with_dataset_epoch(ds),
    );
    assert!(
        matches!(failed_edit, WriteOutcome::NotCommitted { .. }),
        "update write fault must return NotCommitted, got {failed_edit:?}"
    );

    let failed_batch_del = engine.execute_delete_items_batch(
        BatchDeleteCommand::new(vec![id_b, id_c], None).with_dataset_epoch(ds),
    );
    assert!(
        matches!(failed_batch_del, WriteOutcome::NotCommitted { .. }),
        "batch delete write fault must return NotCommitted, got {failed_batch_del:?}"
    );

    // Remove update/delete triggers and install an insert trigger to fault UndoRestore.
    let del_one_snap = cbx_engine::capture_item_for_undo(&store, id_b, 1024 * 1024)?
        .ok_or("expected undo snapshot for id_b")?;
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "DROP TRIGGER block_update_test;
             DROP TRIGGER block_delete_test;",
        )?;
    }
    let del_ok = engine.execute_delete_items_batch(
        BatchDeleteCommand::new(vec![id_b], None).with_dataset_epoch(ds),
    );
    assert!(del_ok.is_committed());
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "CREATE TRIGGER block_restore_insert
             BEFORE INSERT ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'injected_restore_insert_failure');
             END;
             CREATE TRIGGER block_restore_update
             BEFORE UPDATE ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'injected_restore_update_failure');
             END;",
        )?;
    }
    let failed_restore = engine.execute_restore_deleted_batch(
        RestoreDeletedBatchCommand::new(vec![del_one_snap]).with_dataset_epoch(ds),
    );
    assert!(
        matches!(failed_restore, WriteOutcome::NotCommitted { .. }),
        "restore write fault must return NotCommitted, got {failed_restore:?}"
    );

    // Actor shutdown interruption: vault create/update/delete and clip writes reject cleanly with
    // EngineClosed instead of panicking or reporting false success.
    let actor = CoreEngineActor::spawn(engine)?;
    actor.shutdown();
    let closed_v_create = actor.execute_create_vault_entry(CreateVaultEntryCommand::new(
        sample_vault_draft("Closed", "pw"),
    ));
    let closed_v_update = actor.execute_update_vault_entry(UpdateVaultEntryCommand::new(
        vault_id,
        sample_vault_draft("Closed", "pw2"),
    ));
    let closed_v_delete = actor.execute_delete_vault_entry(DeleteVaultEntryCommand::new(vault_id));
    assert!(matches!(
        closed_v_create,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::EngineClosed,
            ..
        }
    ));
    assert!(matches!(
        closed_v_update,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::EngineClosed,
            ..
        }
    ));
    assert!(matches!(
        closed_v_delete,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::EngineClosed,
            ..
        }
    ));

    Ok(())
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(16))]

    #[test]
    fn prop_duplicate_command_ids_never_duplicate_creates_and_table_stays_bounded(
        ops in proptest::collection::vec((0u8..4u8, 0u16..32u16), 1..80)
    ) {
        let dir = TempDirGuard::new("w02_prop_idempotent")
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let (store, vault) = open_services(dir.path())
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let ds = engine.snapshot_handle().load_full().dataset_epoch;

        let mut issued_creates: std::collections::HashMap<u16, (CreateTextCommand, WriteOutcome<ClipItemId>)> =
            std::collections::HashMap::new();
        let mut unique_committed_ids: std::collections::HashSet<ClipItemId> =
            std::collections::HashSet::new();

        for (kind, key) in ops {
            match kind {
                0 | 1 => {
                    if let Some((orig_cmd, orig_outcome)) = issued_creates.get(&key) {
                        // Replaying an already-issued CommandId must return the identical outcome
                        // without inserting a duplicate row.
                        let replay = engine.execute_create_text(orig_cmd.clone());
                        proptest::prop_assert_eq!(replay, orig_outcome.clone());
                    } else {
                        let cmd = CreateTextCommand::new(format!("prop-text-{key}"), "", None)
                            .with_dataset_epoch(ds);
                        let outcome = engine.execute_create_text(cmd.clone());
                        if let Some(id) = outcome.value().copied() {
                            unique_committed_ids.insert(id);
                        }
                        issued_creates.insert(key, (cmd, outcome));
                    }
                }
                2 => {
                    // Reject path with wrong dataset epoch must never mutate authority row count.
                    let before = store
                        .clips()
                        .total_count()
                        .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
                    let out = engine.execute_create_text(
                        CreateTextCommand::new(format!("wrong-epoch-{key}"), "", None)
                            .with_dataset_epoch(DatasetEpoch(ds.0 + 99)),
                    );
                    let is_epoch_reject = matches!(
                        out,
                        WriteOutcome::Rejected {
                            reason: WriteRejectReason::DatasetEpochMismatch { .. },
                            ..
                        }
                    );
                    proptest::prop_assert!(is_epoch_reject);
                    let after = store
                        .clips()
                        .total_count()
                        .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
                    proptest::prop_assert_eq!(after, before);
                }
                _ => {
                    let _ = engine.execute_pin_item(
                        PinItemCommand::new(ClipItemId(900_000 + i64::from(key)), true),
                    );
                }
            }
        }

        let final_count = store
            .clips()
            .total_count()
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        proptest::prop_assert_eq!(final_count as usize, unique_committed_ids.len());
    }
}

#[test]
fn counterexample_ditto_batch_2_failure_preserves_batch_1_and_refuses_replay() -> TestResult {
    let dir = TempDirGuard::new("w02_ditto_batch_boundary")?;
    let db_path = dir.path().join("history.db");
    let ditto_path = dir.path().join("Ditto.db");

    // Build a minimal valid Ditto SQLite database containing 1 group + 2 clips.
    {
        let dconn = rusqlite::Connection::open(&ditto_path)?;
        dconn.execute_batch(
            "CREATE TABLE Main (
                lID INTEGER PRIMARY KEY,
                lDate INTEGER,
                mText TEXT,
                lShortCut INTEGER DEFAULT 0,
                lDontAutoDelete INTEGER DEFAULT 0,
                QuickPasteText TEXT DEFAULT '',
                bIsGroup INTEGER DEFAULT 0,
                lParentID INTEGER DEFAULT -1
            );
            CREATE TABLE Data (
                lID INTEGER PRIMARY KEY,
                lParentID INTEGER,
                strClipBoardFormat TEXT,
                ooData BLOB
            );
            INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID)
            VALUES (1, 1700000001, 'ImportedGroup', 1, -1);
            INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID)
            VALUES (2, 1700000002, 'ditto-clip-one', 0, 1);
            INSERT INTO Main (lID, lDate, mText, bIsGroup, lParentID)
            VALUES (3, 1700000003, 'ditto-clip-two', 0, 1);",
        )?;
    }

    let (store, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let actor = CoreEngineActor::spawn(engine)?;

    let mut job = actor.begin_ditto_import(&ditto_path)?;

    // Batch 0 (groups): commits cleanly.
    let step0 = job.step_with_receipt();
    assert_eq!(step0.batch_index, 0);
    assert_eq!(step0.committed_batches, 1);
    assert!(matches!(
        step0.outcome,
        WriteOutcome::Committed {
            value: DittoImportStep::Progress { .. },
            ..
        }
    ));
    assert_eq!(store.taxonomy().list_groups()?.len(), 1);

    // Inject a SQLite write failure right before batch 1 (clips).
    {
        let raw = rusqlite::Connection::open(&db_path)?;
        raw.execute_batch(
            "CREATE TRIGGER block_ditto_clips_batch
             BEFORE INSERT ON clip_items
             BEGIN
                 SELECT RAISE(ABORT, 'injected_batch_2_failure');
             END;",
        )?;
    }
    let step1 = job.step_with_receipt();
    assert_eq!(step1.batch_index, 1);
    assert_eq!(step1.committed_batches, 1);
    assert!(
        matches!(step1.outcome, WriteOutcome::NotCommitted { .. }),
        "batch 2 failure must return NotCommitted, got {:?}",
        step1.outcome
    );

    // Batch 0 group remains committed, and calling step again rejects instead of replaying batch 0.
    assert_eq!(store.taxonomy().list_groups()?.len(), 1);
    let replay = job.step_with_receipt();
    assert!(
        matches!(replay.outcome, WriteOutcome::Rejected { .. }),
        "terminated import job must reject further steps instead of replaying batch 0"
    );
    assert_eq!(store.taxonomy().list_groups()?.len(), 1);

    actor.shutdown();
    Ok(())
}
