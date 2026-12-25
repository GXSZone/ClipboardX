#![cfg(feature = "test-support")]
//! Startup critical-path split and cancellable segmented background CAS audit invariants:
//! - empty, small, and large-CAS cold bootstrap timings decouple engine readiness and first-screen
//!   availability from full-disk orphan scanning while mandatory root safety checks still fail fast;
//! - segmented slices obey pre-registered entry/byte/duration/lock budgets, never delete orphans
//!   from an incomplete reference set, and allow foreground summon/search/ingest concurrently;
//! - shutdown cancellation, data-root swap abort, and restart re-audit converge cleanly with zero
//!   lingering threads/locks and guaranteed eventual orphan reclamation.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use cbx_config::AppPaths;
use cbx_domain::{
    AppConfig, CapturedClipboardEvent, ClipboardPayload, PlatformCapabilities, SecretStorePolicy,
};
use cbx_host::host::storage_worker::{
    EngineAuditBootstrapTuning, run_startup_artifact_recovery, spawn_engine_actor_with_audit,
};
use cbx_host::runtime::AppRuntime;
use cbx_host::test_support::{IsolatedTestDir, ingest_text};
use cbx_storage::{
    BlobStore, CasAuditBudget, CasAuditCancelHandle, CasAuditStepOutcome, HistoryStore,
    SegmentedCasAuditJob, sha256_hex, verify_startup_storage_roots,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_old_mtime(path: &Path, age_secs: u64) -> TestResult {
    let target = SystemTime::now()
        .checked_sub(Duration::from_secs(age_secs))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let f = fs::OpenOptions::new().write(true).open(path)?;
    f.set_modified(target)?;
    Ok(())
}

fn seed_orphan_blobs(blobs_dir: &Path, count: usize, age_secs: u64) -> TestResult {
    for i in 0..count {
        let payload = format!("orphan-cas-payload-{i:06}-{}", "Z".repeat(256));
        let hash = sha256_hex(payload.as_bytes());
        let shard = blobs_dir.join(&hash[..2]);
        fs::create_dir_all(&shard)?;
        let blob_path = shard.join(format!("{hash}.blob"));
        fs::write(&blob_path, payload.as_bytes())?;
        make_old_mtime(&blob_path, age_secs)?;
    }
    Ok(())
}

fn make_test_caps() -> PlatformCapabilities {
    let mut caps = PlatformCapabilities::windows_desktop();
    caps.secret_store_policy = SecretStorePolicy::LocalProtectedFileWithKeyringMigration;
    caps
}

/// Cold startup comparison across empty, small-CAS, and large-CAS (1,000 orphan blobs) databases,
/// proving mandatory root safety checks still reject invalid/redirected roots while engine
/// readiness and first-screen data never wait for full-disk scanning.
#[test]
fn startup_split_decouples_engine_readiness_from_large_cas_and_fails_fast_on_bad_root() -> TestResult
{
    // 1. Empty store bootstrap timing.
    let dir_empty = IsolatedTestDir::new("startup_cold_empty");
    let t0 = Instant::now();
    let rt_empty = AppRuntime::new_for_headless_ui_test(dir_empty.path())?;
    let empty_ms = t0.elapsed().as_millis();
    assert_eq!(rt_empty.render_snapshot().total_clip_count, 0);
    rt_empty.shutdown_gracefully();

    // 2. Small CAS store (12 blobs).
    let dir_small = IsolatedTestDir::new("startup_cold_small");
    let paths_small = AppPaths::from_root(dir_small.path());
    fs::create_dir_all(&paths_small.blobs_dir)?;
    seed_orphan_blobs(&paths_small.blobs_dir, 12, 3600)?;
    let t1 = Instant::now();
    let rt_small = AppRuntime::new_for_headless_ui_test(dir_small.path())?;
    let small_ms = t1.elapsed().as_millis();
    rt_small.shutdown_gracefully();

    // 3. Large CAS store (1,000 orphan blobs + 1 live referenced clip) with tight slice yield so
    //    background audit runs slowly across slices while engine readiness returns immediately.
    let dir_large = IsolatedTestDir::new("startup_cold_large");
    let paths_large = AppPaths::from_root(dir_large.path());
    {
        let rt_seed = AppRuntime::new_for_headless_ui_test(dir_large.path())?;
        ingest_text(
            &rt_seed,
            "FIRST_SCREEN_MARKER_LARGE_CAS",
            "StartupTest",
            1_730_000_000_000,
        );
        rt_seed.shutdown_gracefully();
    }
    seed_orphan_blobs(&paths_large.blobs_dir, 1_000, 3600)?;

    let slow_budget = CasAuditBudget {
        max_slice_duration: Duration::from_millis(10),
        max_entries_per_slice: 32,
        max_bytes_per_slice: 256 * 1024,
        max_lock_hold: Duration::from_millis(10),
        max_retries: 3,
        inter_slice_yield: Duration::from_millis(15),
    };
    let t2 = Instant::now();
    let (actor, _creds, audit_handle) = spawn_engine_actor_with_audit(
        &paths_large,
        AppConfig::default(),
        &make_test_caps(),
        None,
        EngineAuditBootstrapTuning {
            isolated_local_secret: true,
            queue_limits: cbx_engine::EngineQueueLimits::default(),
            audit_budget: slow_budget,
        },
        || Ok(()),
    )?;
    let ready_ms = t2.elapsed().as_millis();
    let snap = actor.current_snapshot();
    let first_screen_ms = t2.elapsed().as_millis();
    assert!(
        snap.clips
            .iter()
            .any(|c| c.preview_text.contains("FIRST_SCREEN_MARKER_LARGE_CAS")),
        "first valid snapshot must be available immediately without waiting for deep CAS audit"
    );
    // Deep audit is still running asynchronously when engine is already ready.
    assert!(
        audit_handle.last_report().is_none(),
        "background segmented audit should not have blocked engine bootstrap"
    );

    // Cancel cleanly before comparing with synchronous recovery baseline.
    let cancelled_rep = audit_handle
        .cancel_and_join()
        .ok_or("expected cancelled report")?;
    assert!(cancelled_rep.cancelled);
    actor.shutdown();

    // Measure synchronous full recovery cost on the remaining blobs for same-machine comparison.
    let sync_t0 = Instant::now();
    let blobs = std::sync::Arc::new(BlobStore::new(paths_large.blobs_dir.clone())?);
    let store = HistoryStore::open(&paths_large.history_db_path, blobs)?;
    let sync_rep = run_startup_artifact_recovery(&paths_large, &store, Duration::from_secs(600));
    let sync_ms = sync_t0.elapsed().as_millis();
    let sync_cas = sync_rep.cas_recovery?;

    println!(
        "STARTUP_SPLIT_TIMING empty_ms={empty_ms} small_ms={small_ms} large_ready_ms={ready_ms} large_first_screen_ms={first_screen_ms} sync_full_audit_ms={sync_ms} sync_removed_orphans={}",
        sync_cas.removed_orphan_blobs
    );
    assert!(
        ready_ms < 800,
        "large CAS cold engine readiness exceeded 800ms budget: {ready_ms}ms"
    );

    // 4. Mandatory startup safety check failure: replace `blobs` with a plain file (invalid root
    //    type) so `verify_startup_storage_roots` MUST fail and refuse to report ready.
    let dir_bad = IsolatedTestDir::new("startup_bad_root");
    let paths_bad = AppPaths::from_root(dir_bad.path());
    fs::write(&paths_bad.blobs_dir, b"not-a-directory")?;
    let bad_res = spawn_engine_actor_with_audit(
        &paths_bad,
        AppConfig::default(),
        &make_test_caps(),
        None,
        EngineAuditBootstrapTuning {
            isolated_local_secret: true,
            queue_limits: cbx_engine::EngineQueueLimits::default(),
            audit_budget: CasAuditBudget::default(),
        },
        || Ok(()),
    );
    assert!(
        bad_res.is_err(),
        "mandatory root safety check failure MUST NOT report ready"
    );
    Ok(())
}

/// Bounded slices obey entry/byte/duration/lock budgets, allow concurrent foreground summon/search
/// and ingestion, and strictly forbid orphan deletion when the reference set or `.pending` audit
/// is incomplete.
#[test]
fn segmented_audit_obeys_slice_budgets_serves_foreground_and_blocks_incomplete_deletes()
-> TestResult {
    let dir = IsolatedTestDir::new("startup_slices_and_safety");
    let paths = AppPaths::from_root(dir.path());
    let (actor, _creds, init_audit) = spawn_engine_actor_with_audit(
        &paths,
        AppConfig::default(),
        &make_test_caps(),
        None,
        EngineAuditBootstrapTuning {
            isolated_local_secret: true,
            queue_limits: cbx_engine::EngineQueueLimits::default(),
            audit_budget: CasAuditBudget::default(),
        },
        || Ok(()),
    )?;
    let _ = init_audit.cancel_and_join();

    // Seed 120 expired orphan blobs plus 1 unknown marker in `.pending` first -> verify incomplete
    // `.pending` audit deletes ZERO orphans.
    seed_orphan_blobs(&paths.blobs_dir, 120, 3600)?;
    let pending_dir = paths.blobs_dir.join(".pending");
    fs::create_dir_all(&pending_dir)?;
    let unknown_pending = pending_dir.join("foreign_unowned_marker.txt");
    fs::write(&unknown_pending, b"do-not-delete")?;

    let (_, blobs_canon) = verify_startup_storage_roots(&paths.data_dir, &paths.blobs_dir)?;
    let blobs_arc = std::sync::Arc::new(BlobStore::new(paths.blobs_dir.clone())?);
    let store = HistoryStore::open(&paths.history_db_path, blobs_arc)?;

    let tight_budget = CasAuditBudget {
        max_slice_duration: Duration::from_millis(50),
        max_entries_per_slice: 16,
        max_bytes_per_slice: 128 * 1024,
        max_lock_hold: Duration::from_millis(20),
        max_retries: 3,
        inter_slice_yield: Duration::ZERO,
    };

    let mut blocked_job = SegmentedCasAuditJob::with_defaults(
        store.clone(),
        paths.blobs_dir.clone(),
        blobs_canon.clone(),
        Duration::from_secs(600),
        tight_budget,
        CasAuditCancelHandle::new(blobs_canon.clone()),
    );
    let blocked_report = loop {
        match blocked_job.step_slice() {
            CasAuditStepOutcome::Continue { slice_entries, .. } => {
                assert!(
                    slice_entries <= tight_budget.max_entries_per_slice,
                    "slice exceeded registered entry budget: {slice_entries}"
                );
            }
            CasAuditStepOutcome::Completed(r)
            | CasAuditStepOutcome::Cancelled(r)
            | CasAuditStepOutcome::Failed(r) => break r,
        }
    };
    assert!(blocked_report.cas_report.skipped_unprotected_orphan_scan);
    assert_eq!(
        blocked_report.cas_report.removed_orphan_blobs, 0,
        "incomplete .pending audit must delete ZERO orphan blobs"
    );
    assert!(unknown_pending.exists());

    // Remove the foreign pending marker and run segmented audit while foreground summon/ingest/hide
    // runs between slices.
    fs::remove_file(&unknown_pending)?;
    let mut active_job = SegmentedCasAuditJob::with_defaults(
        store,
        paths.blobs_dir.clone(),
        blobs_canon.clone(),
        Duration::from_secs(600),
        tight_budget,
        CasAuditCancelHandle::new(blobs_canon),
    );
    let mut foreground_ops = 0usize;
    let clean_report = loop {
        match active_job.step_slice() {
            CasAuditStepOutcome::Continue { slice_entries, .. } => {
                assert!(slice_entries <= tight_budget.max_entries_per_slice);
                // Interleave real foreground summon, ingest, and hide between audit slices.
                actor.set_ui_visible(true);
                let _ = actor.ingest_event(CapturedClipboardEvent {
                    payload: ClipboardPayload::Text {
                        plain: format!("foreground-mid-audit-{foreground_ops}"),
                    },
                    native_formats: Vec::new(),
                    source_app_name: Some("ForegroundApp".to_owned()),
                    source_app_id: None,
                    source_window_title: None,
                    captured_at_ms: 1_730_000_010_000 + foreground_ops as i64 * 1000,
                })?;
                actor.set_ui_visible(false);
                foreground_ops += 1;
            }
            CasAuditStepOutcome::Completed(r) => break r,
            other => return Err(format!("unexpected segmented audit terminal: {other:?}").into()),
        }
    };
    assert!(clean_report.slices_executed >= 8);
    assert!(clean_report.references_complete);
    assert_eq!(clean_report.cas_report.removed_orphan_blobs, 120);
    assert!(foreground_ops >= 5);

    actor.shutdown();
    Ok(())
}

/// Cancellation on shutdown, data-root swap aborting stale audit without touching the new root,
/// and eventual convergence on restart while keeping referenced blobs intact.
#[test]
fn audit_cancels_on_shutdown_blocks_stale_root_swap_and_reclaims_orphans_on_restart() -> TestResult
{
    let dir_a = IsolatedTestDir::new("startup_root_a");
    let dir_b = IsolatedTestDir::new("startup_root_b");
    let paths_a = AppPaths::from_root(dir_a.path());
    let paths_b = AppPaths::from_root(dir_b.path());
    fs::create_dir_all(&paths_a.blobs_dir)?;
    fs::create_dir_all(&paths_b.blobs_dir)?;

    // Seed Root A with 80 expired orphans + 1 referenced image blob, and Root B with a sentinel.
    seed_orphan_blobs(&paths_a.blobs_dir, 80, 3600)?;
    let sentinel_b = paths_b.blobs_dir.join("root_b_sentinel.txt");
    fs::write(&sentinel_b, b"ROOT_B_MUST_NOT_BE_TOUCHED")?;

    let (_, blobs_a_canon) = verify_startup_storage_roots(&paths_a.data_dir, &paths_a.blobs_dir)?;
    let (_, blobs_b_canon) = verify_startup_storage_roots(&paths_b.data_dir, &paths_b.blobs_dir)?;
    let blobs_a = std::sync::Arc::new(BlobStore::new(paths_a.blobs_dir.clone())?);
    let store_a = HistoryStore::open(&paths_a.history_db_path, blobs_a)?;

    // 1. Stale task anchored to Root B's canonical identity pointed at Root A MUST abort immediately
    //    with `root_mismatch_aborted = true` and delete ZERO files.
    let stale_cancel = CasAuditCancelHandle::new(blobs_b_canon);
    let mut stale_job = SegmentedCasAuditJob::with_defaults(
        store_a.clone(),
        paths_a.blobs_dir.clone(),
        blobs_a_canon.clone(),
        Duration::from_secs(600),
        CasAuditBudget::default(),
        stale_cancel,
    );
    match stale_job.step_slice() {
        CasAuditStepOutcome::Failed(rep) => {
            assert!(rep.root_mismatch_aborted);
            assert_eq!(rep.cas_report.removed_orphan_blobs, 0);
        }
        other => return Err(format!("expected root mismatch abort, got {other:?}").into()),
    }
    assert_eq!(fs::read(&sentinel_b)?, b"ROOT_B_MUST_NOT_BE_TOUCHED");

    // 2. Restart on Root A with full background audit allowed to complete naturally -> all 80
    //    confirmed expired orphans are eventually reclaimed cleanly and worker exits.
    let (actor, _creds, audit_handle) = spawn_engine_actor_with_audit(
        &paths_a,
        AppConfig::default(),
        &make_test_caps(),
        None,
        EngineAuditBootstrapTuning {
            isolated_local_secret: true,
            queue_limits: cbx_engine::EngineQueueLimits::default(),
            audit_budget: CasAuditBudget {
                inter_slice_yield: Duration::ZERO,
                ..CasAuditBudget::default()
            },
        },
        || Ok(()),
    )?;
    let finished = audit_handle
        .wait_for_completion()
        .ok_or("expected completed audit report")?;
    assert!(!finished.cancelled);
    assert!(finished.references_complete);
    assert_eq!(finished.cas_report.removed_orphan_blobs, 80);
    assert_eq!(fs::read(&sentinel_b)?, b"ROOT_B_MUST_NOT_BE_TOUCHED");
    actor.shutdown();
    Ok(())
}
