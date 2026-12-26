//! Controlled concurrency invariants proving that a vault lock request or dataset switch
//! unconditionally invalidates any earlier queued, in-flight, or late-completing unlock or
//! initialization request, while permitting subsequent explicit unlocks.

mod common;
#[path = "common/services.rs"]
mod services;

use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::time::{Duration, Instant};

use cbx_domain::{AppConfig, VaultCategory, VaultEntryDraft, VaultUnlockPolicy};
use cbx_engine::{
    CoreEngine, CoreEngineActor, EngineCommand, EngineQueueLimits, VaultAuthOutcome, VaultAuthStage,
};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_draft(title: &str) -> VaultEntryDraft {
    VaultEntryDraft {
        title: title.to_owned(),
        username: "alice".to_owned(),
        password: "super-secret-value".to_owned(),
        login_url: "https://example.invalid".to_owned(),
        category: VaultCategory::Work,
        totp_secret: String::new(),
        note: String::new(),
        auto_submit: false,
    }
}

fn spawn_actor_with_vault(
    tag: &str,
    limits: EngineQueueLimits,
    policy: VaultUnlockPolicy,
) -> Result<(TempDirGuard, CoreEngineActor), Box<dyn std::error::Error>> {
    let dir = TempDirGuard::new(tag)?;
    let (store, vault) = open_services(dir.path())?;
    let mut cfg = AppConfig::default();
    cfg.local.vault_unlock_policy = policy;
    let engine = CoreEngine::new(store, vault, cfg)?;
    let actor = CoreEngineActor::spawn_with_limits(engine, limits)?;
    Ok((dir, actor))
}

fn install_writer_latch(
    actor: &CoreEngineActor,
) -> Result<mpsc::Sender<()>, Box<dyn std::error::Error>> {
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    actor.send(EngineCommand::Task(Box::new(move |_| {
        let _ = entered_tx.send(());
        let _ = release_rx.recv_timeout(Duration::from_secs(10));
    })))?;
    entered_rx.recv_timeout(Duration::from_secs(5))?;
    Ok(release_tx)
}

#[test]
fn queued_passphrase_and_trusted_unlocks_fail_closed_under_normal_and_dual_full_queues()
-> TestResult {
    for (dual_full, trusted_mode) in [(false, false), (true, false), (true, true)] {
        let policy = if trusted_mode {
            VaultUnlockPolicy::TrustedDeviceNoPrompt
        } else {
            VaultUnlockPolicy::default()
        };
        let limits = if dual_full {
            EngineQueueLimits {
                control_capacity: 4,
                work_capacity: 4,
                work_max_bytes: 2 * 1024 * 1024,
            }
        } else {
            EngineQueueLimits {
                control_capacity: 4,
                work_capacity: 8,
                work_max_bytes: 4 * 1024 * 1024,
            }
        };
        let (_dir, actor) = spawn_actor_with_vault("lock_supersedes_queued", limits, policy)?;
        actor.init_vault_with_passphrase(b"secret-pass", trusted_mode)?;
        let entry_id = actor.create_vault_entry(sample_draft("BankPortal"))?;
        actor.lock_vault()?;
        actor.sync_barrier()?;
        assert!(!actor.current_snapshot().vault_unlocked);

        // 1. Pause the single-writer engine thread behind an explicit latch.
        let release_latch = install_writer_latch(&actor)?;

        // 2. Submit unlock while paused and verify it is accepted in the work queue.
        let depth_before = actor.queue_metrics().work_current_depth;
        let rx = if trusted_mode {
            actor.submit_try_unlock_vault_trusted(
                cbx_domain::VaultTrustedUnlockOrigin::ExplicitUser,
            )?
        } else {
            actor.submit_unlock_vault_with_passphrase(b"secret-pass", false)?
        };
        assert!(
            actor.queue_metrics().work_current_depth > depth_before,
            "unlock request must be enqueued behind blocked writer"
        );

        // If exercising dual-full saturation, fill remaining work and control capacities before lock.
        if dual_full {
            let mut fillers = 0usize;
            while actor.send(EngineCommand::Task(Box::new(|_| {}))).is_ok() && fillers < 16 {
                fillers += 1;
            }
            for step in 0..10 {
                actor.set_ui_visible(step % 2 == 0);
            }
        }

        // 3. Issue priority lock: read authorization must be revoked immediately without blocking.
        let epoch_before = actor.snapshot_handle().gate().current_epochs().vault;
        let lock_receipt = actor.lock_vault_with_receipt();
        assert!(lock_receipt.is_accepted());
        assert!(
            actor.snapshot_handle().gate().current_epochs().vault > epoch_before,
            "lock must bump VaultEpoch immediately upon acceptance"
        );

        // 4. Release the writer latch and verify the superseded unlock cannot reopen the vault.
        let _ = release_latch.send(());
        let outcome = rx.recv_timeout(Duration::from_secs(5))??;
        assert_eq!(
            outcome,
            VaultAuthOutcome::SupersededByLock {
                persisted_init: false,
            },
            "stale queued unlock (dual_full={dual_full}, trusted={trusted_mode}) must be superseded"
        );
        actor.sync_barrier()?;
        assert!(!actor.current_snapshot().vault_unlocked);
        assert!(actor.load_vault_secret(entry_id).is_err());

        actor.shutdown();
    }
    Ok(())
}

#[test]
fn in_flight_lock_at_every_stage_including_init_prevents_stale_session_and_reports_durable_init()
-> TestResult {
    // Part 1: lock during BeforeAuthWork, AfterAuthBeforePublish, and AfterPublishBeforeReply on unlock.
    for target_stage in [
        VaultAuthStage::BeforeAuthWork,
        VaultAuthStage::AfterAuthBeforePublish,
        VaultAuthStage::AfterPublishBeforeReply,
    ] {
        let (_dir, actor) = spawn_actor_with_vault(
            "lock_mid_flight_unlock",
            EngineQueueLimits::default(),
            VaultUnlockPolicy::default(),
        )?;
        actor.init_vault_with_passphrase(b"midflight-pass", false)?;
        let entry_id = actor.create_vault_entry(sample_draft("MidFlightAccount"))?;
        actor.lock_vault()?;
        actor.sync_barrier()?;

        let (hit_tx, hit_rx) = mpsc::channel::<()>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let go_rx = Arc::new(Mutex::new(go_rx));
        let hit_tx = Arc::new(Mutex::new(hit_tx));
        actor.set_vault_auth_stage_hook(Some(Arc::new(move |stage| {
            if stage == target_stage {
                if let Ok(tx) = hit_tx.lock() {
                    let _ = tx.send(());
                }
                if let Ok(rx) = go_rx.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                }
            }
        })));

        let unlock_rx = actor.submit_unlock_vault_with_passphrase(b"midflight-pass", false)?;
        hit_rx.recv_timeout(Duration::from_secs(5))?;

        // Issue lock while the unlock is parked at the exact stage checkpoint.
        let lock_receipt = actor.lock_vault_with_receipt();
        assert!(lock_receipt.is_accepted());
        let revoked_epoch = actor.snapshot_handle().gate().current_epochs().vault;

        // Release the parked auth stage.
        let _ = go_tx.send(());
        let outcome = unlock_rx.recv_timeout(Duration::from_secs(5))??;
        assert_eq!(
            outcome,
            VaultAuthOutcome::SupersededByLock {
                persisted_init: false,
            },
            "lock at {target_stage:?} must supersede in-flight unlock"
        );
        actor.set_vault_auth_stage_hook(None);
        actor.sync_barrier()?;
        assert!(!actor.current_snapshot().vault_unlocked);
        assert!(actor.snapshot_handle().gate().current_epochs().vault >= revoked_epoch);
        assert!(actor.load_vault_secret(entry_id).is_err());

        actor.shutdown();
    }

    // Part 2: lock right after vault initialization writes to disk but before session publication.
    {
        let (dir, actor) = spawn_actor_with_vault(
            "lock_mid_flight_init",
            EngineQueueLimits::default(),
            VaultUnlockPolicy::default(),
        )?;
        let (hit_tx, hit_rx) = mpsc::channel::<()>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        let go_rx = Arc::new(Mutex::new(go_rx));
        let hit_tx = Arc::new(Mutex::new(hit_tx));
        actor.set_vault_auth_stage_hook(Some(Arc::new(move |stage| {
            if stage == VaultAuthStage::AfterAuthBeforePublish {
                if let Ok(tx) = hit_tx.lock() {
                    let _ = tx.send(());
                }
                if let Ok(rx) = go_rx.lock() {
                    let _ = rx.recv_timeout(Duration::from_secs(10));
                }
            }
        })));

        let init_rx = actor.submit_init_vault_with_passphrase(b"init-durable-pass", false)?;
        hit_rx.recv_timeout(Duration::from_secs(5))?;
        assert!(actor.lock_vault_with_receipt().is_accepted());
        let _ = go_tx.send(());

        let outcome = init_rx.recv_timeout(Duration::from_secs(5))??;
        assert_eq!(
            outcome,
            VaultAuthOutcome::SupersededByLock {
                persisted_init: true,
            },
            "init superseded after disk write must honestly report persisted_init=true while staying locked"
        );
        actor.set_vault_auth_stage_hook(None);
        actor.sync_barrier()?;
        assert!(!actor.current_snapshot().vault_unlocked);
        assert!(
            dir.path().join("vault.db").exists(),
            "durable vault initialization file must remain intact on disk"
        );
        actor.shutdown();

        // Cold reopen verifies the persisted vault exists and unlocks cleanly with the new passphrase.
        let (store2, vault2) = open_services(dir.path())?;
        let engine2 = CoreEngine::new(store2, vault2, AppConfig::default())?;
        let actor2 = CoreEngineActor::spawn(engine2)?;
        assert!(!actor2.current_snapshot().vault_unlocked);
        let unlocked = actor2.unlock_vault_with_passphrase_checked(b"init-durable-pass", false)?;
        assert!(matches!(unlocked, VaultAuthOutcome::Unlocked { .. }));
        assert!(actor2.current_snapshot().vault_unlocked);
        actor2.shutdown();
    }

    Ok(())
}

#[test]
fn consecutive_locks_and_dataset_reload_invalidate_old_unlocks_while_new_explicit_unlock_succeeds()
-> TestResult {
    let (_dir, actor) = spawn_actor_with_vault(
        "double_lock_and_reload",
        EngineQueueLimits::default(),
        VaultUnlockPolicy::default(),
    )?;
    actor.init_vault_with_passphrase(b"explicit-pass", false)?;
    let entry_id = actor.create_vault_entry(sample_draft("ExplicitRecovery"))?;
    actor.lock_vault()?;
    actor.sync_barrier()?;

    // 1. Consecutive double lock invalidates queued unlock.
    let release1 = install_writer_latch(&actor)?;
    let stale_rx = actor.submit_unlock_vault_with_passphrase(b"explicit-pass", false)?;
    assert!(actor.lock_vault_with_receipt().is_accepted());
    assert!(actor.lock_vault_with_receipt().is_accepted());
    let _ = release1.send(());
    assert_eq!(
        stale_rx.recv_timeout(Duration::from_secs(5))??,
        VaultAuthOutcome::SupersededByLock {
            persisted_init: false,
        }
    );
    assert!(!actor.current_snapshot().vault_unlocked);

    // 2. Dataset epoch transition (reload_from_storage) invalidates an earlier queued unlock.
    let release2 = install_writer_latch(&actor)?;
    let stale_before_reload = actor.submit_unlock_vault_with_passphrase(b"explicit-pass", false)?;
    actor.snapshot_handle().gate().bump_dataset_epoch();
    let _ = release2.send(());
    assert_eq!(
        stale_before_reload.recv_timeout(Duration::from_secs(5))??,
        VaultAuthOutcome::SupersededByLock {
            persisted_init: false,
        }
    );
    assert!(!actor.current_snapshot().vault_unlocked);

    // 3. Explicit new unlock issued AFTER all locks and epoch bumps succeeds cleanly.
    let started = Arc::new(Barrier::new(2));
    let started_bg = Arc::clone(&started);
    let actor_bg = actor.clone();
    let handle = std::thread::spawn(move || {
        started_bg.wait();
        actor_bg.unlock_vault_with_passphrase_checked(b"explicit-pass", false)
    });
    started.wait();
    let t0 = Instant::now();
    let fresh_outcome = handle.join().map_err(|_| "explicit unlock panicked")??;
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "explicit unlock after lock must not stall"
    );
    assert!(matches!(fresh_outcome, VaultAuthOutcome::Unlocked { .. }));
    assert!(actor.current_snapshot().vault_unlocked);
    let detail = actor.load_vault_secret(entry_id)?;
    assert_eq!(detail.password, "super-secret-value");

    actor.shutdown();
    Ok(())
}
