//! Regression coverage for the bounded AppKit main-thread handoff job-table lock discipline.
//!
//! A stand-in "main" thread receives the posted token and runs the real trampoline, so the
//! handoff is exercised end to end without a live AppKit run loop.

use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use super::{
    execute_main_thread_handoff_job, main_thread_handoff_jobs, run_main_thread_handoff_bounded,
};

#[derive(Debug, PartialEq, Eq)]
struct Probe {
    thread: thread::ThreadId,
    value: u32,
}

fn job_table_len() -> usize {
    main_thread_handoff_jobs()
        .lock()
        .map(|jobs| jobs.len())
        .unwrap_or(usize::MAX)
}

/// Spawns a stand-in main thread that waits for the posted token, optionally delays, and then
/// runs the real trampoline exactly as `_dispatch_main_q` would. Returns the thread's id when
/// joined.
fn spawn_fake_main(delay: Duration) -> (mpsc::Sender<usize>, thread::JoinHandle<thread::ThreadId>) {
    let (tx, rx) = mpsc::channel::<usize>();
    let handle = thread::spawn(move || {
        let main_id = thread::current().id();
        if let Ok(token) = rx.recv_timeout(Duration::from_secs(5)) {
            thread::sleep(delay);
            // SAFETY: `token` is a key in the handoff job table created by this test's own handoff.
            unsafe { execute_main_thread_handoff_job(token as *mut c_void) };
        }
        main_id
    });
    (tx, handle)
}

#[test]
fn counterexample_background_handoff_completes_when_main_thread_runs_the_trampoline() {
    // 1. Live main thread: the job table lock must be released before waiting, otherwise the main
    //    thread blocks on it for the whole budget and the handoff always times out.
    let (tx, fake_main) = spawn_fake_main(Duration::ZERO);
    let caller = thread::spawn(move || {
        run_main_thread_handoff_bounded(
            Duration::from_millis(400),
            || Probe {
                thread: thread::current().id(),
                value: 42,
            },
            move |token| {
                let _ = tx.send(token);
            },
        )
    });
    let started = Instant::now();
    let outcome = caller.join().unwrap_or(None);
    let elapsed = started.elapsed();
    let main_id = fake_main.join().unwrap_or_else(|_| thread::current().id());
    let probe = outcome.unwrap_or(Probe {
        thread: thread::current().id(),
        value: 0,
    });
    assert_eq!(
        probe.value, 42,
        "handoff must complete once the main thread runs the trampoline"
    );
    assert_eq!(
        probe.thread, main_id,
        "closure must execute on the main thread"
    );
    assert!(
        elapsed < Duration::from_millis(400),
        "handoff must not wait for the full budget when the main thread is responsive: {elapsed:?}"
    );
    assert_eq!(
        job_table_len(),
        0,
        "completed job must leave no table entry"
    );

    // 2. No main thread drains the queue: fail closed within the budget, drop the closure
    //    without running it, and reclaim the table entry.
    let ran = Arc::new(AtomicBool::new(false));
    let ran_in_job = Arc::clone(&ran);
    let caller = thread::spawn(move || {
        run_main_thread_handoff_bounded(
            Duration::from_millis(60),
            move || {
                ran_in_job.store(true, Ordering::Release);
                1u32
            },
            |_| {},
        )
    });
    assert_eq!(caller.join().unwrap_or(Some(1)), None);
    assert!(!ran.load(Ordering::Acquire));
    assert_eq!(job_table_len(), 0, "timed-out job must be reclaimed");

    // 3. The main thread runs the trampoline only after the caller gave up: the reclaimed closure
    //    must never execute and the table must stay clean.
    let ran_late = Arc::new(AtomicBool::new(false));
    let ran_in_late_job = Arc::clone(&ran_late);
    let (tx_late, late_main) = spawn_fake_main(Duration::from_millis(150));
    let caller = thread::spawn(move || {
        run_main_thread_handoff_bounded(
            Duration::from_millis(40),
            move || {
                ran_in_late_job.store(true, Ordering::Release);
                7u32
            },
            move |token| {
                let _ = tx_late.send(token);
            },
        )
    });
    assert_eq!(caller.join().unwrap_or(Some(7)), None);
    assert!(!ran_late.load(Ordering::Acquire));
    let _ = late_main.join();
    assert!(
        !ran_late.load(Ordering::Acquire),
        "closure reclaimed after timeout must never execute later"
    );
    assert_eq!(job_table_len(), 0);
}
