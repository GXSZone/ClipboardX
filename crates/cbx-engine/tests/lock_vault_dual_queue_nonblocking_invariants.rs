//! Discriminating concurrency tests proving `CoreEngineActor::lock_vault` never blocks when
//! both the work channel and priority control channel are simultaneously saturated, immediately
//! revokes read authorization, converges to real vault lock once the writer unblocks without
//! extra messages, coalesces repeated locks with zero secondary side effects, and handles
//! shutdown/closed-channel races cleanly.

mod common;
#[path = "common/services.rs"]
mod services;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cbx_domain::{AppConfig, CreateTextCommand, VaultCategory, VaultEntryDraft};
use cbx_engine::{CoreEngine, CoreEngineActor, EngineCommand, EngineQueueLimits, VaultLockReceipt};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Independent latch guard that always releases the paused writer on drop so a failing assertion
/// never leaves the actor thread wedged.
struct WriterLatch {
    state: Mutex<(bool, bool)>, // (entered, released)
    cvar: Condvar,
}

impl WriterLatch {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((false, false)),
            cvar: Condvar::new(),
        })
    }

    fn enter_and_wait(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.0 = true;
            self.cvar.notify_all();
            while !guard.1 {
                guard = match self.cvar.wait(guard) {
                    Ok(g) => g,
                    Err(p) => p.into_inner(),
                };
            }
        }
    }

    fn wait_until_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        if let Ok(mut guard) = self.state.lock() {
            while !guard.0 {
                let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                match self.cvar.wait_timeout(guard, rem) {
                    Ok((g, _)) => guard = g,
                    Err(p) => guard = p.into_inner().0,
                }
            }
            return true;
        }
        false
    }

    fn release(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.1 = true;
            self.cvar.notify_all();
        }
    }
}

struct LatchAutoRelease(Arc<WriterLatch>);

impl Drop for LatchAutoRelease {
    fn drop(&mut self) {
        self.0.release();
    }
}

fn spawn_actor_with_unlocked_vault(
    dir: &TempDirGuard,
    control_capacity: usize,
    work_capacity: usize,
) -> Result<(CoreEngineActor, cbx_domain::VaultEntryId), Box<dyn std::error::Error>> {
    let (history, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(history, vault, AppConfig::default())?;
    let limits = EngineQueueLimits {
        control_capacity,
        work_capacity,
        work_max_bytes: 1024 * 1024,
    };
    let actor = CoreEngineActor::spawn_with_limits(engine, limits)?;
    actor.init_vault_with_passphrase(b"rev02-strong-passphrase", false)?;
    let vault_id = actor.create_vault_entry(VaultEntryDraft {
        title: "DualFull Canary".to_owned(),
        username: "canary@example.com".to_owned(),
        password: "secret".to_owned(),
        login_url: "https://canary.example".to_owned(),
        note: String::new(),
        totp_secret: String::new(),
        category: VaultCategory::Server,
        auto_submit: false,
    })?;
    actor.sync_barrier()?;
    Ok((actor, vault_id))
}

#[test]
fn rev02_a_lock_vault_returns_immediately_when_both_work_and_control_queues_are_full() -> TestResult
{
    let dir = TempDirGuard::new("rev02_a_dual_full")?;
    let (actor, vault_id) = spawn_actor_with_unlocked_vault(&dir, 4, 4)?;
    let before_snap = actor.current_snapshot();
    assert!(before_snap.vault_unlocked);

    // 1. Park the writer thread on a controlled latch with unconditional drop-release safety.
    let latch = WriterLatch::new();
    let _auto_release = LatchAutoRelease(Arc::clone(&latch));
    let latch_for_worker = Arc::clone(&latch);
    actor.send(EngineCommand::Task(Box::new(move |_| {
        latch_for_worker.enter_and_wait();
    })))?;
    assert!(latch.wait_until_entered(Duration::from_secs(2)));

    // 2. Saturate the work queue completely (capacity = 4).
    for _ in 0..4 {
        actor.send_background_task(64, |_| {})?;
    }
    assert!(
        actor.send_background_task(64, |_| {}).is_err(),
        "work queue must be saturated at capacity 4"
    );

    // 3. Saturate the priority control queue completely (capacity = 4).
    for _ in 0..4 {
        actor.cancel_background_work();
    }

    // 4. Third caller invokes `lock_vault_with_receipt()` while BOTH queues are full and writer is latched.
    let returned = Arc::new(AtomicBool::new(false));
    let returned_flag = Arc::clone(&returned);
    let actor_caller = actor.clone();
    let caller_handle = thread::spawn(move || {
        let receipt = actor_caller.lock_vault_with_receipt();
        returned_flag.store(true, Ordering::Release);
        receipt
    });

    // Independent observer verifies return AND immediate revocation BEFORE releasing the latch.
    let deadline = Instant::now() + Duration::from_millis(300);
    while !returned.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let returned_while_latched = returned.load(Ordering::Acquire);
    let auth_revoked_while_latched = !actor.revocation_gate().authorize_vault_access(
        vault_id,
        before_snap.dataset_epoch,
        before_snap.vault_epoch,
    );

    latch.release();
    let receipt = caller_handle.join().map_err(|_| "caller thread panicked")?;
    actor.shutdown();

    assert!(
        returned_while_latched,
        "lock_vault must return immediately without waiting for control channel capacity"
    );
    assert!(
        auth_revoked_while_latched,
        "read authorization must be revoked immediately before writer unblocks"
    );
    assert!(matches!(
        receipt,
        VaultLockReceipt::Accepted {
            request_gen: 1,
            control_wakeup_queued: false
        }
    ));

    Ok(())
}

#[test]
fn rev02_b_dual_full_repeated_locks_converge_without_extra_messages_and_finish_interactive_writes()
-> TestResult {
    let dir = TempDirGuard::new("rev02_b_converge")?;
    let (actor, _vault_id) = spawn_actor_with_unlocked_vault(&dir, 4, 4)?;
    assert!(actor.current_snapshot().vault_unlocked);

    // 1. Hold writer on latch.
    let latch = WriterLatch::new();
    let _auto_release = LatchAutoRelease(Arc::clone(&latch));
    let latch_for_worker = Arc::clone(&latch);
    actor.send(EngineCommand::Task(Box::new(move |_| {
        latch_for_worker.enter_and_wait();
    })))?;
    assert!(latch.wait_until_entered(Duration::from_secs(2)));

    // 2. Enqueue 2 interactive writes (each must produce exactly one terminal outcome) and 2
    //    background jobs to fill work queue (capacity = 4).
    let write_outcomes = Arc::new(AtomicUsize::new(0));
    let mut write_handles = Vec::new();
    for idx in 0..2 {
        let a = actor.clone();
        let counter = Arc::clone(&write_outcomes);
        write_handles.push(thread::spawn(move || {
            let out = a.execute_create_text(CreateTextCommand::new(
                format!("dual-full-write-{idx}"),
                String::new(),
                None,
            ));
            if out.is_committed() {
                counter.fetch_add(1, Ordering::AcqRel);
            }
            out
        }));
    }
    // Wait until both interactive writes are enqueued into the work channel.
    let enqueue_deadline = Instant::now() + Duration::from_secs(2);
    while actor.queue_metrics().work_current_depth < 2 && Instant::now() < enqueue_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(actor.queue_metrics().work_current_depth, 2);
    actor.send_background_task(64, |_| {})?;
    actor.send_background_task(64, |_| {})?;
    assert!(actor.send_background_task(64, |_| {}).is_err());

    // 3. Fill control queue (capacity = 4), then issue repeated locks, cancel, and hide while full.
    for _ in 0..4 {
        actor.cancel_background_work();
    }
    let r1 = actor.lock_vault_with_receipt();
    let r2 = actor.lock_vault_with_receipt();
    let r3 = actor.lock_vault_with_receipt();
    actor.cancel_background_work();
    actor.set_ui_visible(false);
    assert!(r1.is_accepted() && r2.is_accepted() && r3.is_accepted());

    // 4. Release ONLY the writer latch — send NO extra control messages or sync_barrier!
    latch.release();

    // Observe convergence purely via lock-free atomic state.
    let converge_deadline = Instant::now() + Duration::from_secs(2);
    while actor.lock_vault_state().applied_gen < 3 && Instant::now() < converge_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    let state = actor.lock_vault_state();
    assert_eq!(state.desired_gen, 3);
    assert_eq!(state.applied_gen, 3);
    assert_eq!(
        state.real_lock_executions, 1,
        "three coalesced locks must execute real vault lock at most once with zero secondary side effects"
    );
    assert!(state.last_error.is_none());
    assert!(!actor.current_snapshot().vault_unlocked);

    // Every accepted interactive write completed with a terminal committed receipt.
    for handle in write_handles {
        let out = handle.join().map_err(|_| "write thread panicked")?;
        assert!(out.is_committed());
    }
    assert_eq!(write_outcomes.load(Ordering::Acquire), 2);

    // Calling lock_vault again while already locked must remain a zero-side-effect no-op.
    let r4 = actor.lock_vault_with_receipt();
    assert!(r4.is_accepted());
    let noop_deadline = Instant::now() + Duration::from_secs(2);
    while actor.lock_vault_state().applied_gen < 4 && Instant::now() < noop_deadline {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(actor.lock_vault_state().real_lock_executions, 1);

    actor.shutdown();
    Ok(())
}

#[test]
fn rev02_c_closed_and_shutdown_race_never_block_or_falsely_report_locked() -> TestResult {
    // --- Part 1: Already closed actor ---
    {
        let dir = TempDirGuard::new("rev02_c_closed")?;
        let (actor, vault_id) = spawn_actor_with_unlocked_vault(&dir, 4, 4)?;
        let before = actor.current_snapshot();
        actor.shutdown();

        let state = actor.lock_vault_state();
        assert!(state.closed);

        // Lock on closed actor returns Closed / Err without falsely reporting success, while
        // still advancing VaultEpoch so previously issued read authorization never returns.
        let receipt = actor.lock_vault_with_receipt();
        assert!(matches!(receipt, VaultLockReceipt::Closed { .. }));
        assert!(actor.lock_vault().is_err());
        assert!(!actor.revocation_gate().authorize_vault_access(
            vault_id,
            before.dataset_epoch,
            before.vault_epoch
        ));

        // New writes after shutdown are rejected cleanly.
        let rejected_write = actor.execute_create_text(CreateTextCommand::new(
            "after-close-write",
            String::new(),
            None,
        ));
        assert!(!rejected_write.is_committed());
    }

    // --- Part 2: Shutdown racing with lock_vault & new writes while both queues are full ---
    {
        let dir = TempDirGuard::new("rev02_c_race")?;
        let (actor, vault_id) = spawn_actor_with_unlocked_vault(&dir, 4, 4)?;
        let before = actor.current_snapshot();

        let latch = WriterLatch::new();
        let _auto_release = LatchAutoRelease(Arc::clone(&latch));
        let latch_for_worker = Arc::clone(&latch);
        actor.send(EngineCommand::Task(Box::new(move |_| {
            latch_for_worker.enter_and_wait();
        })))?;
        assert!(latch.wait_until_entered(Duration::from_secs(2)));

        for _ in 0..4 {
            actor.send_background_task(64, |_| {})?;
        }
        for _ in 0..4 {
            actor.cancel_background_work();
        }

        // Trigger concurrent shutdown, lock_vault, and new write while both queues are full.
        let a_shut = actor.clone();
        let shut_handle = thread::spawn(move || {
            a_shut.shutdown();
        });
        let a_lock = actor.clone();
        let lock_handle = thread::spawn(move || a_lock.lock_vault_with_receipt());
        let a_write = actor.clone();
        let write_handle = thread::spawn(move || {
            a_write.execute_create_text(CreateTextCommand::new(
                "race-write-during-shutdown",
                String::new(),
                None,
            ))
        });

        // Wait briefly so all three race against the full queues, then release the writer latch.
        thread::sleep(Duration::from_millis(40));
        latch.release();

        // All threads must finish promptly without hanging; worker thread joins cleanly.
        let start = Instant::now();
        shut_handle.join().map_err(|_| "shutdown thread panicked")?;
        let _lock_receipt = lock_handle.join().map_err(|_| "lock thread panicked")?;
        let write_out = write_handle.join().map_err(|_| "write thread panicked")?;
        assert!(start.elapsed() < Duration::from_secs(3));
        assert!(actor.lock_vault_state().closed);
        assert!(!write_out.is_committed());
        assert!(!actor.revocation_gate().authorize_vault_access(
            vault_id,
            before.dataset_epoch,
            before.vault_epoch
        ));
    }

    Ok(())
}
