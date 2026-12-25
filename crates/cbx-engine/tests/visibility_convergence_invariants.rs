//! Visibility notification convergence tests proving that final show/hide transitions never get
//! dropped under saturated dual queues or producer/consumer wakeup interleavings, observed solely
//! via side-effect-free state snapshots without sending any follow-up wakeup, query, or barrier.

mod common;
#[path = "common/services.rs"]
mod services;

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cbx_domain::{AppConfig, CapturedClipboardEvent, ClipboardPayload};
use cbx_engine::{
    CoreEngine, CoreEngineActor, EngineCommand, EngineQueueLimits, VisibilityControlState,
    VisibilityUpdateReceipt,
};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct WriterLatch {
    state: Mutex<(bool, bool)>,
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

fn spawn_actor(
    dir: &TempDirGuard,
    control_capacity: usize,
    work_capacity: usize,
) -> Result<CoreEngineActor, Box<dyn std::error::Error>> {
    let (history, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(history, vault, AppConfig::default())?;
    let actor = CoreEngineActor::spawn_with_limits(
        engine,
        EngineQueueLimits {
            control_capacity,
            work_capacity,
            work_max_bytes: 4 * 1024 * 1024,
        },
    )?;
    Ok(actor)
}

fn make_capture(text: &str, ts_ms: i64) -> CapturedClipboardEvent {
    CapturedClipboardEvent {
        payload: ClipboardPayload::Text {
            plain: text.to_owned(),
        },
        source_app_name: Some("test-app".to_owned()),
        source_app_id: None,
        source_window_title: None,
        captured_at_ms: ts_ms,
        native_formats: Vec::new(),
    }
}

/// Polls only the side-effect-free `visibility_state()` read point until `predicate` holds.
/// Never sends any control command, query, toggle, or barrier.
fn wait_for_visibility_state(
    actor: &CoreEngineActor,
    timeout: Duration,
    predicate: impl Fn(&VisibilityControlState) -> bool,
) -> Option<VisibilityControlState> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let state = actor.visibility_state();
        if predicate(&state) {
            return Some(state);
        }
        thread::sleep(Duration::from_millis(5));
    }
    let final_state = actor.visibility_state();
    predicate(&final_state).then_some(final_state)
}

#[test]
fn hidden_to_visible_single_request_under_full_control_queue_converges_without_followup()
-> TestResult {
    let dir = TempDirGuard::new("cbx-vis-show-full")?;
    let actor = spawn_actor(&dir, 4, 4)?;

    let hide_receipt = actor.set_ui_visible_with_receipt(false);
    let VisibilityUpdateReceipt::Accepted {
        desired_gen: hide_gen,
        ..
    } = hide_receipt
    else {
        return Err(format!("expected Accepted hide receipt, got {hide_receipt:?}").into());
    };
    let hidden_state = wait_for_visibility_state(&actor, Duration::from_secs(2), |s| {
        s.applied_gen >= hide_gen && !s.engine_visible
    })
    .ok_or("engine did not converge to initial hidden state")?;
    assert!(!hidden_state.applied_visible);
    assert!(!hidden_state.engine_visible);

    // Background capture while hidden leaves full snapshot stale and refreshes first-screen projection.
    let latest_id = actor
        .ingest_event(make_capture(
            "synthetic-hidden-capture-latest",
            1_700_000_001_000,
        ))?
        .ok_or("expected ingested clip id")?;
    assert!(
        !actor
            .current_snapshot()
            .clips
            .iter()
            .any(|c| c.id == latest_id),
        "hidden ingest must defer full RenderSnapshot refresh"
    );
    assert!(
        actor
            .current_first_screen()
            .clips
            .iter()
            .any(|c| c.id == latest_id),
        "hidden ingest must keep first-screen safe projection up to date"
    );

    // Pause single writer and saturate both work queue and control queue.
    let latch = WriterLatch::new();
    let _release = LatchAutoRelease(Arc::clone(&latch));
    let worker_latch = Arc::clone(&latch);
    actor.send(EngineCommand::Task(Box::new(move |_| {
        worker_latch.enter_and_wait();
    })))?;
    assert!(latch.wait_until_entered(Duration::from_secs(2)));

    for _ in 0..4 {
        let _ = actor.send_background_task(64, |_| {});
    }
    for _ in 0..8 {
        actor.cancel_background_work();
    }

    // Request show exactly once while control queue is saturated.
    let started = Instant::now();
    let show_receipt = actor.set_ui_visible_with_receipt(true);
    let call_elapsed = started.elapsed();
    assert!(
        call_elapsed < Duration::from_millis(50),
        "set_ui_visible blocked for {call_elapsed:?} under saturated control queue"
    );
    let VisibilityUpdateReceipt::Accepted {
        desired_gen: show_gen,
        desired_visible: true,
        control_wakeup_queued: false,
    } = show_receipt
    else {
        return Err(format!(
            "expected Accepted(wakeup_queued=false) under full queue, got {show_receipt:?}"
        )
        .into());
    };

    // Release writer and observe strictly via side-effect-free read points (zero follow-up messages).
    latch.release();
    let converged = wait_for_visibility_state(&actor, Duration::from_secs(2), |s| {
        s.applied_gen == show_gen && s.engine_visible && s.applied_visible
    })
    .ok_or_else(|| {
        format!(
            "single show request did not converge without follow-up: {:?}",
            actor.visibility_state()
        )
    })?;
    assert_eq!(converged.desired_gen, show_gen);
    assert_eq!(converged.applied_gen, show_gen);
    assert!(converged.engine_visible);
    assert!(converged.last_error.is_none());

    // Latest data captured during hidden mode must now be materialized in RenderSnapshot.
    assert!(
        actor
            .current_snapshot()
            .clips
            .iter()
            .any(|c| c.id == latest_id),
        "transition to visible under saturated control queue must publish latest deferred data"
    );

    actor.shutdown();
    Ok(())
}

#[test]
fn visible_to_hidden_single_request_under_dual_full_queues_stops_visible_refreshes_and_keeps_first_screen_fresh()
-> TestResult {
    let dir = TempDirGuard::new("cbx-vis-hide-full")?;
    let actor = spawn_actor(&dir, 4, 4)?;
    let init = actor.visibility_state();
    assert!(init.engine_visible, "engine starts in visible state");

    // Hold writer and saturate both work and control channels.
    let latch = WriterLatch::new();
    let _release = LatchAutoRelease(Arc::clone(&latch));
    let worker_latch = Arc::clone(&latch);
    actor.send(EngineCommand::Task(Box::new(move |_| {
        worker_latch.enter_and_wait();
    })))?;
    assert!(latch.wait_until_entered(Duration::from_secs(2)));

    for _ in 0..4 {
        let _ = actor.send_background_task(64, |_| {});
    }
    for _ in 0..8 {
        actor.cancel_background_work();
    }

    // Request hide exactly once under dual saturation.
    let started = Instant::now();
    let hide_receipt = actor.set_ui_visible_with_receipt(false);
    assert!(started.elapsed() < Duration::from_millis(50));
    let VisibilityUpdateReceipt::Accepted {
        desired_gen: hide_gen,
        desired_visible: false,
        control_wakeup_queued: false,
    } = hide_receipt
    else {
        return Err(
            format!("expected Accepted(false, wakeup_queued=false), got {hide_receipt:?}").into(),
        );
    };

    // Release writer and verify hidden convergence without sending any follow-up visibility message.
    latch.release();
    let converged = wait_for_visibility_state(&actor, Duration::from_secs(2), |s| {
        s.applied_gen == hide_gen && !s.engine_visible && !s.applied_visible
    })
    .ok_or_else(|| {
        format!(
            "single hide request did not converge without follow-up: {:?}",
            actor.visibility_state()
        )
    })?;
    assert!(!converged.engine_visible);
    assert!(!converged.applied_visible);

    // Subsequent background capture must NOT refresh full visible snapshot, yet must update first-screen projection.
    let snap_rev_before = actor.current_snapshot().revision;
    let hidden_clip_id = actor
        .ingest_event(make_capture(
            "synthetic-capture-after-hidden-convergence",
            1_700_000_002_000,
        ))?
        .ok_or("expected ingested clip id")?;
    let snap_after = actor.current_snapshot();
    assert_eq!(
        snap_after.revision, snap_rev_before,
        "hidden engine must not materialize full RenderSnapshot on background ingest"
    );
    assert!(
        !snap_after.clips.iter().any(|c| c.id == hidden_clip_id),
        "hidden engine full snapshot must remain deferred"
    );
    assert!(
        actor
            .current_first_screen()
            .clips
            .iter()
            .any(|c| c.id == hidden_clip_id),
        "safe first-screen projection must still refresh while hidden"
    );

    actor.shutdown();
    Ok(())
}

#[test]
fn interleaved_show_hide_sequences_converge_without_regression_or_idle_wakeups() -> TestResult {
    let dir = TempDirGuard::new("cbx-vis-interleave")?;
    let actor = spawn_actor(&dir, 4, 8)?;

    let sequences: &[&[bool]] = &[
        &[false, true, false, true, false],
        &[true, false, true, false, true],
        &[false, false, false, true, true],
        &[true, true, true, false, false],
        &[false, true, false, true, false, true, false, true],
        &[true, false, true, false, true, false, true, false],
    ];

    for (round, seq) in sequences.iter().enumerate() {
        let mut last_gen = 0_u64;
        let mut expected_final = true;
        for (idx, &vis) in seq.iter().enumerate() {
            if idx % 2 == 1 {
                actor.cancel_background_work();
            }
            let receipt = actor.set_ui_visible_with_receipt(vis);
            let VisibilityUpdateReceipt::Accepted { desired_gen, .. } = receipt else {
                return Err(
                    format!("round {round} step {idx} unexpected receipt {receipt:?}").into(),
                );
            };
            assert!(desired_gen > last_gen);
            last_gen = desired_gen;
            expected_final = vis;
            if idx % 3 == 0 {
                thread::yield_now();
            }
        }

        // Wait purely on the independent read point with zero follow-up notifications.
        let converged = wait_for_visibility_state(&actor, Duration::from_secs(2), |s| {
            s.applied_gen == last_gen
                && s.applied_visible == expected_final
                && s.engine_visible == expected_final
        })
        .ok_or_else(|| {
            format!(
                "round {round} failed to converge to {expected_final}: {:?}",
                actor.visibility_state()
            )
        })?;
        assert_eq!(converged.desired_gen, last_gen);
        assert_eq!(converged.applied_gen, last_gen);
        assert_eq!(converged.engine_visible, expected_final);
    }

    // Prove zero periodic wakeups and zero busy-spin once settled.
    thread::sleep(Duration::from_millis(30));
    let settled = actor.visibility_state();
    thread::sleep(Duration::from_millis(250));
    let after_idle = actor.visibility_state();
    assert_eq!(
        after_idle.loop_wakeups, settled.loop_wakeups,
        "actor loop must not experience periodic wakeups or busy-spin when idle"
    );
    assert_eq!(
        after_idle.apply_executions, settled.apply_executions,
        "idle actor must not re-apply visibility"
    );
    assert_eq!(after_idle.engine_visible, settled.engine_visible);

    actor.shutdown();
    Ok(())
}

#[test]
fn closed_actor_visibility_update_reports_closed_without_blocking() -> TestResult {
    let dir = TempDirGuard::new("cbx-vis-closed")?;
    let actor = spawn_actor(&dir, 4, 4)?;
    actor.shutdown();

    let state = actor.visibility_state();
    assert!(state.closed);

    let started = Instant::now();
    let receipt = actor.set_ui_visible_with_receipt(false);
    assert!(started.elapsed() < Duration::from_millis(50));
    assert!(
        matches!(
            receipt,
            VisibilityUpdateReceipt::Closed {
                desired_visible: false,
                ..
            }
        ),
        "closed actor must return VisibilityUpdateReceipt::Closed, got {receipt:?}"
    );
    Ok(())
}
