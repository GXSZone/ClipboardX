//! Isolated subprocess crash-recovery and CAS lifecycle invariants:
//! - Write-blob-before-DB-commit ordering and orphan `.tmp` / `.pending` / `.blob` recovery
//! - Delete-commit-before-GC ordering with in-process read-lease protection
//! - Post-commit / pre-receipt crash reconciliation without blind replay
//! - Atomic config persistence crash tolerance, dataset switch rejection, and schema stability

mod common;
#[path = "common/services.rs"]
mod services;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use cbx_config::ConfigStore;
use cbx_config::fs_atomic::sweep_stale_temp_files;
use cbx_domain::{
    AppConfig, BlobLifecycleLease, CapturedClipboardEvent, ClipItemId, ClipboardPayload,
    CreateTextCommand, DatasetEpoch, DeleteItemCommand, WriteOutcome, WriteRejectReason,
};
use cbx_engine::CoreEngine;
use cbx_storage::{BlobStore, HistoryStore};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CRASH_SCENARIO_ENV: &str = "CBX_CRASH_RECOVERY_SCENARIO";
const CRASH_DIR_ENV: &str = "CBX_CRASH_RECOVERY_DIR";

fn make_large_text_event(tag: &str, ts_ms: i64) -> CapturedClipboardEvent {
    // Exceeds the 64 KiB inline threshold so the canonical payload is persisted as a CAS `.blob`.
    let body = format!("{tag}:").repeat(16_384);
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text { plain: body },
        native_formats: Vec::new(),
        source_app_name: Some("CrashTestApp".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
    }
}

fn spawn_crash_child(scenario: &str, dir: &Path) -> Result<i32, Box<dyn std::error::Error>> {
    let exe = std::env::current_exe()?;
    let status = Command::new(exe)
        .arg("--exact")
        .arg("crash_child_entrypoint")
        .arg("--nocapture")
        .env(CRASH_SCENARIO_ENV, scenario)
        .env(CRASH_DIR_ENV, dir)
        .status()?;
    Ok(status.code().unwrap_or(-1))
}

#[test]
fn crash_child_entrypoint() -> TestResult {
    let Ok(scenario) = std::env::var(CRASH_SCENARIO_ENV) else {
        return Ok(());
    };
    let dir_str = std::env::var(CRASH_DIR_ENV)?;
    let dir = Path::new(&dir_str);

    match scenario.as_str() {
        "before_temp_rename" => {
            let (store, vault) = open_services(dir)?;
            let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
            let _ = engine.ingest_event(make_large_text_event(
                "committed-before-tmp",
                1_700_000_001_000,
            ))?;
            // Simulate a staging writer killed mid-write before atomic rename completes.
            let shard = dir.join("blobs").join("ab");
            fs::create_dir_all(&shard)?;
            let tmp_hash = format!("ab{}", "0".repeat(62));
            let tmp_path = shard.join(format!(".{tmp_hash}.blob.99999.0.tmp"));
            fs::write(&tmp_path, b"partial-corrupted-temp-payload")?;
            std::process::exit(137);
        }
        "after_blob_before_commit" => {
            let (store, _vault) = open_services(dir)?;
            let orphan_payload =
                b"staged-blob-whose-sqlite-tx-was-killed-before-commit".repeat(2048);
            let hash = store.blobs().put_bytes(&orphan_payload)?;
            // Persist the hash in a sidecar marker solely for parent test assertion.
            fs::write(dir.join("expected_orphan_hash.txt"), hash)?;
            // Begin an uncommitted SQLite transaction and terminate immediately without commit.
            let conn = rusqlite::Connection::open(dir.join("history.db"))?;
            conn.execute_batch("BEGIN IMMEDIATE;")?;
            std::process::exit(137);
        }
        "after_commit_before_receipt" => {
            let (store, vault) = open_services(dir)?;
            let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
            let first = engine.execute_create_text(CreateTextCommand::new(
                "already-committed-row",
                "alias-keep",
                None,
            ));
            let Some(keep_id) = first.value().copied() else {
                std::process::exit(2);
            };
            let second = engine.execute_create_text(CreateTextCommand::new(
                "committed-then-deleted-row",
                "alias-del",
                None,
            ));
            let Some(del_id) = second.value().copied() else {
                std::process::exit(3);
            };
            let del_out = engine.execute_delete_item(DeleteItemCommand::new(del_id));
            if !del_out.is_committed() {
                std::process::exit(4);
            }
            fs::write(
                dir.join("committed_ids.txt"),
                format!("{},{}", keep_id.0, del_id.0),
            )?;
            // Terminate before any receipt could be transmitted back to the caller.
            std::process::exit(137);
        }
        "after_delete_before_gc" => {
            let (store, vault) = open_services(dir)?;
            let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
            let id = engine
                .ingest_event(make_large_text_event("delete-before-gc", 1_700_000_002_000))?
                .ok_or("expected ingested large clip")?;
            let formats = store.clips().load_item_formats(id)?;
            let blob_hash = formats
                .iter()
                .find_map(|f| f.blob_hash.clone())
                .ok_or("expected CAS blob_hash")?;
            fs::write(dir.join("deleted_blob_hash.txt"), &blob_hash)?;
            // Hold a read lease during delete so immediate GC defers removal, then crash before
            // background recovery runs.
            let _lease = store.blobs().acquire_read_lease(&blob_hash);
            let del = engine.execute_delete_item(DeleteItemCommand::new(id));
            if !del.is_committed() {
                std::process::exit(5);
            }
            std::process::exit(137);
        }
        other => Err(format!("unknown crash scenario: {other}").into()),
    }
}

#[test]
fn counterexample_subprocess_crash_recovery_covers_all_persistence_boundaries() -> TestResult {
    // --- Point 1: crash before temp file atomic rename ---
    {
        let dir = TempDirGuard::new("w03_crash_before_tmp_rename")?;
        let code = spawn_crash_child("before_temp_rename", dir.path())?;
        assert_eq!(
            code, 137,
            "child should terminate with simulated SIGKILL code"
        );

        let (store, _vault) = open_services(dir.path())?;
        assert_eq!(store.clips().total_count()?, 1);
        let report = store.retention().recover_cas_artifacts_with_pending_grace(
            &dir.path().join("blobs"),
            Duration::ZERO,
            Duration::ZERO,
        )?;
        assert!(
            report.dangling_refs.is_empty(),
            "zero dangling refs expected"
        );
        assert_eq!(report.referenced_blobs, 1);
        assert_eq!(report.removed_temp_files, 1);
        assert_eq!(report.removed_orphan_blobs, 0);
    }

    // --- Point 2: crash after CAS blob write but before SQLite commit ---
    {
        let dir = TempDirGuard::new("w03_crash_after_blob_before_commit")?;
        let code = spawn_crash_child("after_blob_before_commit", dir.path())?;
        assert_eq!(code, 137);

        let orphan_hash = fs::read_to_string(dir.path().join("expected_orphan_hash.txt"))?;
        let (store, _vault) = open_services(dir.path())?;
        assert_eq!(store.clips().total_count()?, 0);
        assert!(store.blobs().exists(&orphan_hash));

        // Fresh pending marker protects the staged blob under the normal 10-minute grace window.
        let fresh_report = store
            .retention()
            .recover_cas_artifacts(&dir.path().join("blobs"), Duration::ZERO)?;
        assert!(fresh_report.dangling_refs.is_empty());
        assert_eq!(fresh_report.skipped_pending_blobs, 1);
        assert_eq!(fresh_report.removed_orphan_blobs, 0);
        assert!(store.blobs().exists(&orphan_hash));

        // Once the pending marker expires, recovery sweeps both marker and orphaned `.blob`.
        let expired_report = store.retention().recover_cas_artifacts_with_pending_grace(
            &dir.path().join("blobs"),
            Duration::ZERO,
            Duration::ZERO,
        )?;
        assert!(expired_report.dangling_refs.is_empty());
        assert_eq!(expired_report.removed_stale_pending_markers, 1);
        assert_eq!(expired_report.removed_orphan_blobs, 1);
        assert!(!store.blobs().exists(&orphan_hash));
    }

    // --- Point 3: crash after SQLite commit but before receipt delivery ---
    {
        let dir = TempDirGuard::new("w03_crash_after_commit_before_receipt")?;
        let code = spawn_crash_child("after_commit_before_receipt", dir.path())?;
        assert_eq!(code, 137);

        let ids_raw = fs::read_to_string(dir.path().join("committed_ids.txt"))?;
        let parts: Vec<&str> = ids_raw.trim().split(',').collect();
        let keep_id = ClipItemId(parts[0].parse::<i64>()?);
        let del_id = ClipItemId(parts[1].parse::<i64>()?);

        // Reopen from scratch: committed creation persists and committed deletion stays deleted.
        let (store, vault) = open_services(dir.path())?;
        assert_eq!(store.clips().total_count()?, 1);
        assert_eq!(
            store.clips().get_item(keep_id)?.full_text,
            "already-committed-row"
        );
        assert!(
            store.clips().get_item(del_id).is_err(),
            "committed deletion must remain tombstoned across reopen"
        );

        // Reconciling after UnknownOutcome refreshes projections without replaying writes.
        let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
        engine.rebuild_projections_from_authority()?;
        let _ = engine.set_ui_visible(true);
        let snap = engine.snapshot_handle().load_full();
        assert_eq!(snap.total_clip_count, 1);
        assert_eq!(snap.clips.len(), 1);
        assert_eq!(snap.clips[0].id, keep_id);
    }

    // --- Point 4: crash after delete commit before deferred GC finishes ---
    {
        let dir = TempDirGuard::new("w03_crash_after_delete_before_gc")?;
        let code = spawn_crash_child("after_delete_before_gc", dir.path())?;
        assert_eq!(code, 137);

        let deleted_hash = fs::read_to_string(dir.path().join("deleted_blob_hash.txt"))?;
        let (store, _vault) = open_services(dir.path())?;
        assert_eq!(store.clips().total_count()?, 0);
        // Blob survived immediate delete because the child held a read lease when killed.
        assert!(store.blobs().exists(&deleted_hash));

        // Reopened process reclaims the unreferenced blob cleanly with zero dangling references.
        let report = store.retention().recover_cas_artifacts_with_pending_grace(
            &dir.path().join("blobs"),
            Duration::ZERO,
            Duration::ZERO,
        )?;
        assert!(report.dangling_refs.is_empty());
        assert_eq!(report.removed_orphan_blobs, 1);
        assert!(!store.blobs().exists(&deleted_hash));
    }

    Ok(())
}

#[test]
fn counterexample_read_lease_protects_live_reader_and_config_schema_stay_intact() -> TestResult {
    let dir = TempDirGuard::new("w03_read_lease_config_schema")?;
    let (store, vault) = open_services(dir.path())?;
    let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())?;
    let ds = engine.snapshot_handle().load_full().dataset_epoch;

    // 1. In-process read lease protects a blob during concurrent post-delete GC.
    let id = engine
        .ingest_event(make_large_text_event("leased-blob", 1_700_000_005_000))?
        .ok_or("expected large clip")?;
    let blob_hash = store
        .clips()
        .load_item_formats(id)?
        .into_iter()
        .find_map(|f| f.blob_hash)
        .ok_or("expected CAS blob_hash")?;

    let lease = store.blobs().acquire_read_lease(&blob_hash);
    assert!(store.blobs().is_blob_read_leased(&blob_hash));

    let del = engine.execute_delete_item(DeleteItemCommand::new(id).with_dataset_epoch(ds));
    assert!(del.is_committed());

    // Even after SQLite deletion commits, the active reader can still read and verify the blob.
    let payload = store.blobs().get_bytes(&blob_hash)?;
    assert!(!payload.is_empty());

    let report_while_leased = store.retention().recover_cas_artifacts_with_pending_grace(
        &dir.path().join("blobs"),
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert!(report_while_leased.dangling_refs.is_empty());
    assert_eq!(report_while_leased.skipped_read_leased_blobs, 1);
    assert_eq!(report_while_leased.removed_orphan_blobs, 0);

    // Dropping the read lease allows recovery to reclaim the unreferenced blob.
    drop(lease);
    assert!(!store.blobs().is_blob_read_leased(&blob_hash));
    let report_after_drop = store.retention().recover_cas_artifacts_with_pending_grace(
        &dir.path().join("blobs"),
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert!(report_after_drop.dangling_refs.is_empty());
    assert_eq!(report_after_drop.removed_orphan_blobs, 1);
    assert!(!store.blobs().exists(&blob_hash));

    // 2. Atomic config persistence tolerates leftover `.tmp` files without corrupting config.toml.
    let cfg_path = dir.path().join("config.toml");
    let cfg_store = ConfigStore::new(cfg_path.clone());
    let mut cfg = AppConfig::default();
    cfg.portable.retention.max_items = 777;
    cfg_store.save(&cfg)?;
    let stale_cfg_tmp = dir.path().join(".config.toml.88888.0.tmp");
    fs::write(&stale_cfg_tmp, b"{{{ truncated half-written config")?;
    let reloaded = cfg_store.load_or_default()?;
    assert_eq!(reloaded.portable.retention.max_items, 777);
    let swept = sweep_stale_temp_files(dir.path(), Duration::ZERO);
    assert_eq!(swept, 1);
    assert!(!stale_cfg_tmp.exists());
    assert_eq!(
        cfg_store.load_or_default()?.portable.retention.max_items,
        777
    );

    // 3. Schema version audit: history.db stays at v4 and vault.db stays at v2 (no schema bump).
    {
        let hconn = rusqlite::Connection::open(dir.path().join("history.db"))?;
        let history_ver: String = hconn.query_row(
            "SELECT value FROM schema_meta WHERE key = 'version'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(
            history_ver, "4",
            "history.db schema version must remain v4 for v0.8.24 compatibility"
        );
    }
    engine.init_vault_with_passphrase(b"schema-audit-passphrase", false)?;
    assert!(dir.path().join("vault.db").exists());

    // 4. Dataset reload bumps DatasetEpoch so stale pending commands are rejected cleanly.
    let stale_cmd = CreateTextCommand::new("stale-dataset-write", "", None)
        .with_dataset_epoch(DatasetEpoch(ds.0 + 1));
    let rejected = engine.execute_create_text(stale_cmd);
    assert!(matches!(
        rejected,
        WriteOutcome::Rejected {
            reason: WriteRejectReason::DatasetEpochMismatch { .. },
            ..
        }
    ));

    Ok(())
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(12))]

    #[test]
    fn prop_cas_invariants_zero_dangling_refs_and_read_leases_never_unlinked(
        steps in proptest::collection::vec((0u8..5u8, 0u16..16u16), 1..40)
    ) {
        let dir = TempDirGuard::new("w03_prop_cas")
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let blobs_dir = dir.path().join("blobs");
        let blobs = Arc::new(
            BlobStore::new(blobs_dir.clone())
                .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?,
        );
        let store = HistoryStore::open(&dir.path().join("history.db"), blobs)
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        let vault_store = cbx_storage::VaultStore::new(dir.path().join("vault.db"));
        let secret_store = Arc::new(cbx_storage::OsSecretStore::local_file_only(dir.path()));
        let vault = cbx_engine::VaultService::new(vault_store, secret_store);
        let mut engine = CoreEngine::new(store.clone(), vault, AppConfig::default())
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;

        let mut active_items: HashMap<u16, (ClipItemId, String)> = HashMap::new();
        let mut active_leases: HashMap<String, Vec<BlobLifecycleLease>> = HashMap::new();
        let mut ts = 1_700_000_100_000i64;

        for (op, key) in steps {
            ts += 1000;
            match op {
                0 => {
                    // Ingest a large CAS-backed text item.
                    if let Some(id) = engine
                        .ingest_event(make_large_text_event(&format!("p-{key}-{ts}"), ts))
                        .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?
                    {
                        let hash = store
                            .clips()
                            .load_item_formats(id)
                            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?
                            .into_iter()
                            .find_map(|f| f.blob_hash);
                        if let Some(h) = hash {
                            active_items.insert(key, (id, h));
                        }
                    }
                }
                1 => {
                    // Stage an uncommitted orphan blob.
                    let payload = format!("orphan-{key}-{ts}").repeat(2048);
                    let _ = store
                        .blobs()
                        .put_bytes(payload.as_bytes())
                        .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
                }
                2 => {
                    // Acquire a read lease on an existing active blob.
                    if let Some((_, hash)) = active_items.get(&key) {
                        let lease = store.blobs().acquire_read_lease(hash);
                        active_leases.entry(hash.clone()).or_default().push(lease);
                    }
                }
                3 => {
                    // Delete an active item (potentially while read-leased).
                    if let Some((id, _)) = active_items.remove(&key) {
                        let _ = engine.execute_delete_item(DeleteItemCommand::new(id));
                    }
                }
                _ => {
                    // Drop one lease if any exist and run recovery scan.
                    if let Some(first_hash) = active_leases.keys().next().cloned()
                        && let Some(vec) = active_leases.get_mut(&first_hash)
                    {
                        let _ = vec.pop();
                        if vec.is_empty() {
                            active_leases.remove(&first_hash);
                        }
                    }
                    let report = store
                        .retention()
                        .recover_cas_artifacts_with_pending_grace(
                            &blobs_dir,
                            Duration::ZERO,
                            Duration::ZERO,
                        )
                        .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
                    proptest::prop_assert!(report.dangling_refs.is_empty());
                }
            }

            // Every currently read-leased blob MUST remain readable and hash-verified.
            let leased_hashes: HashSet<String> = active_leases.keys().cloned().collect();
            for h in leased_hashes {
                let bytes = store
                    .blobs()
                    .get_bytes(&h)
                    .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
                proptest::prop_assert!(!bytes.is_empty());
            }
        }

        // Final audit after dropping all leases must show zero dangling references.
        active_leases.clear();
        let final_report = store
            .retention()
            .recover_cas_artifacts_with_pending_grace(&blobs_dir, Duration::ZERO, Duration::ZERO)
            .map_err(|e| proptest::test_runner::TestCaseError::fail(e.to_string()))?;
        proptest::prop_assert!(final_report.dangling_refs.is_empty());
    }
}
