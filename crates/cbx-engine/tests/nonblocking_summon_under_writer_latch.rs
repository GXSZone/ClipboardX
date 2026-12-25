//! Non-blocking summon and coalesced visibility notification tests under an active writer latch.
//!
//! Verifies that blocking the single-writer engine thread behind a latch for up to 2 seconds never
//! blocks `set_ui_visible`, first-screen safe projection reads, or immediate revocation fallback
//! to an unconfirmed safe empty state.

mod common;
#[path = "common/services.rs"]
mod services;

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cbx_domain::{AppConfig, CapturedClipboardEvent, ClipboardPayload};
use cbx_engine::{CoreEngine, CoreEngineActor, EngineCommand};
use common::TempDirGuard;
use services::open_services;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn text_event(text: &str, ts_ms: i64) -> CapturedClipboardEvent {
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

#[test]
fn counterexample_writer_latch_never_blocks_visibility_or_first_screen_projection_and_revokes_cleanly()
-> TestResult {
    let dir = TempDirGuard::new("writer_latch_nonblocking")?;
    let (history, vault) = open_services(dir.path())?;
    let engine = CoreEngine::new(history, vault, AppConfig::default())?;
    let actor = CoreEngineActor::spawn(engine)?;

    // Ingest while hidden so the incremental first-screen projection updates off-screen.
    actor.set_ui_visible(false);
    actor.sync_barrier()?;
    let _ = actor.ingest_event(text_event("before-latch-oldest", 1_700_000_001_000))?;
    let latest_id = actor
        .ingest_event(text_event("before-latch-top-row", 1_700_000_002_000))?
        .ok_or("missing latest clip id")?;
    actor.sync_barrier()?;

    // Install a 2-second writer latch that holds the single-writer engine thread hostage.
    let latch_entered = Arc::new((Mutex::new(false), Condvar::new()));
    let latch_release = Arc::new((Mutex::new(false), Condvar::new()));
    let entered_worker = Arc::clone(&latch_entered);
    let release_worker = Arc::clone(&latch_release);
    actor.send(EngineCommand::Task(Box::new(move |_| {
        {
            let (lock, cv) = &*entered_worker;
            if let Ok(mut started) = lock.lock() {
                *started = true;
                cv.notify_all();
            }
        }
        let (lock, cv) = &*release_worker;
        if let Ok(guard) = lock.lock() {
            let _ = cv.wait_timeout_while(guard, Duration::from_secs(2), |released| !*released);
        }
    })))?;

    // Wait until the writer thread is genuinely blocked inside the latch.
    {
        let (lock, cv) = &*latch_entered;
        let guard = lock.lock().map_err(|_| "entered lock poisoned")?;
        let (guard, _) = cv
            .wait_timeout_while(guard, Duration::from_secs(2), |started| !*started)
            .map_err(|_| "entered wait poisoned")?;
        assert!(*guard, "writer thread must have entered the latch");
    }

    // 1. Burst visibility toggles coalesce and return immediately without blocking on the latch.
    let t0 = Instant::now();
    for step in 0..10 {
        actor.set_ui_visible(step % 2 == 0);
    }
    actor.set_ui_visible(true);
    let vis_elapsed = t0.elapsed();
    assert!(
        vis_elapsed < Duration::from_millis(100),
        "coalesced set_ui_visible blocked for {vis_elapsed:?} under active writer latch"
    );
    assert!(actor.visibility_generation() >= 11);

    // 2. Reading first-screen projection under the latch is wait-free and shows the real top row.
    let t1 = Instant::now();
    let first = actor.current_first_screen();
    let read_elapsed = t1.elapsed();
    assert!(
        read_elapsed < Duration::from_millis(50),
        "first_screen read blocked for {read_elapsed:?}"
    );
    assert!(first.confirmed);
    assert_eq!(first.clips.first().map(|c| c.id), Some(latest_id));
    assert_eq!(
        first.clips.first().map(|c| c.preview_text.as_str()),
        Some("before-latch-top-row")
    );

    // 3. Revoking privacy while the writer is still latched immediately turns the projection into
    //    an unconfirmed safe empty state rather than exposing stale rows.
    actor.revocation_gate().bump_privacy_epoch();
    let revoked_first = actor.current_first_screen();
    assert!(
        !revoked_first.confirmed && revoked_first.clips.is_empty(),
        "revoked projection under writer latch must degrade to unconfirmed safe empty state"
    );

    // Release the latch and verify the writer converges to the final desired visibility (`true`)
    // and publishes a fresh confirmed snapshot.
    {
        let (lock, cv) = &*latch_release;
        if let Ok(mut released) = lock.lock() {
            *released = true;
            cv.notify_all();
        }
    }
    actor.sync_barrier()?;
    let settled = actor.current_snapshot();
    assert!(settled.confirmed);
    assert_eq!(settled.clips.first().map(|c| c.id), Some(latest_id));

    actor.shutdown();
    Ok(())
}
