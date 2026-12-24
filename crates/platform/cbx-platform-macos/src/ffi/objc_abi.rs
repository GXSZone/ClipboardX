//! Architecture-accurate Objective-C `BOOL` ABI, main-thread handoff claim state machine, and
//! deterministic macOS `NSPasteboard` routing/write planning (compiled and tested on all hosts).

use std::ffi::CStr;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(any(target_os = "macos", test))]
use std::sync::{Arc, Mutex, mpsc};
#[cfg(any(target_os = "macos", test))]
use std::time::Duration;

use cbx_domain::ClipboardSensitivity;

#[cfg(target_arch = "aarch64")]
type ObjcBoolRaw = bool;

#[cfg(not(target_arch = "aarch64"))]
type ObjcBoolRaw = i8;

/// Architecture-accurate Objective-C `BOOL` representation matching Apple `<objc/objc.h>`:
/// - `aarch64` (`OBJC_BOOL_IS_BOOL`): 1-byte C `_Bool` (`bool`), type encoding `"B"`.
/// - `x86_64` (`OBJC_BOOL_IS_CHAR`): 1-byte `signed char` (`i8`), type encoding `"c"`, where any
///   non-zero byte returned by legacy AppKit/Foundation selectors is truthy without triggering
///   Rust `bool` validity UB.
#[repr(transparent)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ObjcBool(ObjcBoolRaw);

impl ObjcBool {
    #[cfg(target_arch = "aarch64")]
    pub const YES: Self = Self(true);
    #[cfg(not(target_arch = "aarch64"))]
    pub const YES: Self = Self(1);

    #[cfg(target_arch = "aarch64")]
    pub const NO: Self = Self(false);
    #[cfg(not(target_arch = "aarch64"))]
    pub const NO: Self = Self(0);

    pub const fn from_bool(value: bool) -> Self {
        if value { Self::YES } else { Self::NO }
    }

    #[cfg(target_arch = "aarch64")]
    pub const fn into_bool(self) -> bool {
        self.0
    }

    #[cfg(not(target_arch = "aarch64"))]
    pub const fn into_bool(self) -> bool {
        self.0 != 0
    }

    /// Converts an `x86_64` Objective-C `signed char` `BOOL` byte into a Rust `bool` without UB
    /// even when C/Objective-C callers return arbitrary non-zero values (such as `-1` or `2`).
    pub const fn signed_char_to_bool(raw: i8) -> bool {
        raw != 0
    }
}

impl From<bool> for ObjcBool {
    fn from(value: bool) -> Self {
        Self::from_bool(value)
    }
}

impl From<ObjcBool> for bool {
    fn from(value: ObjcBool) -> Self {
        value.into_bool()
    }
}

/// Returns the Objective-C runtime type-encoding prefix for `BOOL` on the specified architecture.
pub const fn objc_bool_return_encoding(is_aarch64: bool) -> &'static CStr {
    if is_aarch64 { c"B" } else { c"c" }
}

/// Returns the Objective-C method type encoding for `-(BOOL)acceptsFirstMouse:(NSEvent *)`
/// matching `<objc/objc.h>` on `aarch64` (`"B@:@"`) vs `x86_64` (`"c@:@"`).
pub const fn objc_accepts_first_mouse_encoding(is_aarch64: bool) -> &'static CStr {
    if is_aarch64 { c"B@:@" } else { c"c@:@" }
}

/// Method type encoding for `-(BOOL)acceptsFirstMouse:(NSEvent *)` on the current target arch.
pub const CURRENT_ARCH_ACCEPTS_FIRST_MOUSE_ENCODING: &CStr =
    objc_accepts_first_mouse_encoding(cfg!(target_arch = "aarch64"));

/// `NSPasteboardContentsOptions`: empty options (allow standard Universal Clipboard sync).
pub const NS_PASTEBOARD_CONTENTS_OPTIONS_NONE: usize = 0;

/// `NSPasteboardContentsCurrentHostOnly` (`1 << 0`): confines contents to the local Mac so
/// Universal Clipboard Handoff never transmits vault secrets to nearby Apple devices.
pub const NS_PASTEBOARD_CONTENTS_CURRENT_HOST_ONLY: usize = 1 << 0;

/// Pure planning structure describing how a macOS pasteboard write transaction prepares
/// `NSPasteboard` options and whether it commits atomically via a single `NSPasteboardItem`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosPasteboardWritePlan {
    pub prepare_options: usize,
    pub call_clear_contents_after_prepare: bool,
    pub use_single_pasteboard_item: bool,
    pub attach_confidential_markers: bool,
}

/// Computes the deterministic AppKit write plan for `(is_file_list, sensitivity)`.
pub const fn plan_macos_pasteboard_write(
    is_file_list: bool,
    sensitivity: ClipboardSensitivity,
) -> MacosPasteboardWritePlan {
    let confidential = sensitivity.is_confidential();
    MacosPasteboardWritePlan {
        prepare_options: if confidential {
            NS_PASTEBOARD_CONTENTS_CURRENT_HOST_ONLY
        } else {
            NS_PASTEBOARD_CONTENTS_OPTIONS_NONE
        },
        call_clear_contents_after_prepare: false,
        use_single_pasteboard_item: !is_file_list,
        attach_confidential_markers: confidential,
    }
}

/// Execution route selected for a `[NSPasteboard generalPasteboard]` transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosPasteboardThreadRoute {
    /// Already on the AppKit main thread: execute inline inside an autorelease pool.
    ExecuteInlineOnMainThread,
    /// Called from a background watcher/paste thread while AppKit's main runloop is active:
    /// hop onto `_dispatch_main_q` with a bounded timeout that cancels fail-closed rather than
    /// touching non-thread-safe `NSPasteboard` from a background thread.
    DispatchToMainQueueBounded,
    /// Headless CLI / unit-test context without an active AppKit runloop: serialize directly.
    ExecuteSerializedNoRunLoop,
}

/// Selects how a macOS pasteboard transaction reaches `NSPasteboard.generalPasteboard`.
pub const fn plan_macos_pasteboard_thread_route(
    is_main_thread: bool,
    main_runloop_active: bool,
) -> MacosPasteboardThreadRoute {
    if is_main_thread {
        MacosPasteboardThreadRoute::ExecuteInlineOnMainThread
    } else if main_runloop_active {
        MacosPasteboardThreadRoute::DispatchToMainQueueBounded
    } else {
        MacosPasteboardThreadRoute::ExecuteSerializedNoRunLoop
    }
}

/// Lock-free single-winner claim token coordinating `_dispatch_main_q` pasteboard callbacks
/// against bounded caller timeouts so a transaction either executes strictly once on the AppKit
/// main thread or cancels cleanly without deadlocking main-thread `join()` teardown.
#[derive(Debug, Default)]
pub struct MainThreadHandoffClaim(AtomicBool);

impl MainThreadHandoffClaim {
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    /// Attempts to claim exclusive ownership of executing or cancelling the pasteboard closure.
    /// Returns `true` for strictly one caller across all threads.
    pub fn try_claim(&self) -> bool {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub fn is_claimed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Shared state for a single bounded handoff from a worker thread to the AppKit main queue.
#[cfg(any(target_os = "macos", test))]
pub struct MainQueueHandoffJob<F, R> {
    claim: MainThreadHandoffClaim,
    func: Mutex<Option<F>>,
    tx: mpsc::SyncSender<R>,
}

#[cfg(any(target_os = "macos", test))]
impl<F, R> MainQueueHandoffJob<F, R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    /// Claims and executes the closure on the main thread, invoking `run_on_main` so callers can
    /// wrap execution in a pasteboard lock and autorelease pool.
    pub fn execute_on_main(&self, run_on_main: impl FnOnce(F) -> R) {
        if !self.claim.try_claim() {
            return;
        }
        let taken = self
            .func
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(op) = taken {
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_on_main(op)));
            if let Ok(value) = outcome {
                let _ = self.tx.send(value);
            }
        }
    }
}

/// Dispatches `op` onto the AppKit main queue via `enqueue_on_main` and waits up to `timeout`.
///
/// If the timeout expires before the main thread claims the job, the caller reclaims and drops the
/// closure and returns `None` (fail-closed) rather than running non-thread-safe AppKit APIs on a
/// background thread. If the main thread already won the claim right as the timeout elapsed, the
/// caller waits for the in-flight main-thread completion value.
#[cfg(any(target_os = "macos", test))]
pub fn run_main_queue_handoff_bounded<R, F>(
    timeout: Duration,
    op: F,
    enqueue_on_main: impl FnOnce(Arc<MainQueueHandoffJob<F, R>>),
) -> Option<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = mpsc::sync_channel(1);
    let job = Arc::new(MainQueueHandoffJob {
        claim: MainThreadHandoffClaim::new(),
        func: Mutex::new(Some(op)),
        tx,
    });
    enqueue_on_main(Arc::clone(&job));

    match rx.recv_timeout(timeout) {
        Ok(result) => Some(result),
        Err(_) => {
            if job.claim.try_claim() {
                // Main thread did not start the job before timeout: drop closure and fail closed
                // so non-thread-safe AppKit pasteboard APIs never run off the main thread.
                let _ = job
                    .func
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take();
                return None;
            }
            // Main thread already won `try_claim()` right as the timeout elapsed; bound the final
            // completion wait as well so a stalled main-thread AppKit call never wedges the caller.
            rx.recv_timeout(timeout).ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn counterexample_objc_bool_abi_size_encoding_and_x86_64_nonzero_signed_char_truthiness() {
        assert_eq!(std::mem::size_of::<ObjcBool>(), 1);
        assert_eq!(std::mem::align_of::<ObjcBool>(), 1);
        assert!(ObjcBool::YES.into_bool());
        assert!(!ObjcBool::NO.into_bool());
        assert_eq!(ObjcBool::from_bool(true), ObjcBool::YES);
        assert_eq!(ObjcBool::from_bool(false), ObjcBool::NO);

        // Intel x86_64 Objective-C encodes `BOOL` as signed char (`"c"`), whereas Apple Silicon
        // encodes `BOOL` as C `_Bool` (`"B"`).
        assert_eq!(objc_bool_return_encoding(true), c"B");
        assert_eq!(objc_bool_return_encoding(false), c"c");
        assert_eq!(objc_accepts_first_mouse_encoding(true), c"B@:@");
        assert_eq!(objc_accepts_first_mouse_encoding(false), c"c@:@");

        // Any non-zero `signed char` (`1`, `2`, `-1`, `i8::MIN`) on x86_64 must evaluate to `true`
        // without transmuting arbitrary bytes into a Rust `bool`.
        assert!(!ObjcBool::signed_char_to_bool(0));
        for raw in [1i8, 2, 42, 127, -1, -128] {
            assert!(ObjcBool::signed_char_to_bool(raw), "raw={raw}");
        }
    }

    #[test]
    fn counterexample_pasteboard_thread_routing_and_claim_once_prevent_join_deadlock() {
        assert_eq!(
            plan_macos_pasteboard_thread_route(true, true),
            MacosPasteboardThreadRoute::ExecuteInlineOnMainThread
        );
        assert_eq!(
            plan_macos_pasteboard_thread_route(true, false),
            MacosPasteboardThreadRoute::ExecuteInlineOnMainThread
        );
        assert_eq!(
            plan_macos_pasteboard_thread_route(false, true),
            MacosPasteboardThreadRoute::DispatchToMainQueueBounded
        );
        assert_eq!(
            plan_macos_pasteboard_thread_route(false, false),
            MacosPasteboardThreadRoute::ExecuteSerializedNoRunLoop
        );

        let claim = std::sync::Arc::new(MainThreadHandoffClaim::new());
        let mut handles = Vec::new();
        for _ in 0..8 {
            let c = std::sync::Arc::clone(&claim);
            handles.push(std::thread::spawn(move || usize::from(c.try_claim())));
        }
        let winners: usize = handles.into_iter().map(|h| h.join().unwrap_or(0)).sum();
        assert_eq!(
            winners, 1,
            "MainThreadHandoffClaim must admit strictly 1 winner"
        );
        assert!(claim.is_claimed());
    }

    #[test]
    fn counterexample_active_main_runloop_timeout_never_executes_closure_on_background_thread() {
        use std::sync::atomic::AtomicUsize;

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_closure = Arc::clone(&calls);
        let parked_job = Arc::new(Mutex::new(None));
        let parked_capture = Arc::clone(&parked_job);

        let result = run_main_queue_handoff_bounded(
            Duration::from_millis(15),
            move || {
                calls_closure.fetch_add(1, Ordering::AcqRel);
                42u32
            },
            move |job| {
                // Simulate a blocked AppKit main thread that never drains the queue before timeout.
                if let Ok(mut slot) = parked_capture.lock() {
                    *slot = Some(job);
                }
            },
        );
        assert_eq!(
            result, None,
            "timed-out handoff must fail closed with None instead of executing off-main"
        );
        assert_eq!(
            calls.load(Ordering::Acquire),
            0,
            "closure must never execute on the background caller thread"
        );

        // Even if the main queue later drains the stale job, the reclaimed token prevents execution.
        if let Ok(mut slot) = parked_job.lock()
            && let Some(stale) = slot.take()
        {
            stale.execute_on_main(|op| op());
        }
        assert_eq!(calls.load(Ordering::Acquire), 0);
    }

    #[test]
    fn property_main_queue_handoff_never_runs_closure_off_main_thread_or_twice() {
        use std::sync::atomic::AtomicUsize;

        let caller_tid = std::thread::current().id();
        for round in 0..32u64 {
            let main_execs = Arc::new(AtomicUsize::new(0));
            let off_main_execs = Arc::new(AtomicUsize::new(0));
            let m_exec = Arc::clone(&main_execs);
            let o_exec = Arc::clone(&off_main_execs);
            let delay_ms = (round % 5) * 4;
            let timeout_ms = 6 + (round % 3) * 4;

            let outcome = run_main_queue_handoff_bounded(
                Duration::from_millis(timeout_ms),
                move || {
                    if std::thread::current().id() == caller_tid {
                        o_exec.fetch_add(1, Ordering::AcqRel);
                    } else {
                        m_exec.fetch_add(1, Ordering::AcqRel);
                    }
                    round
                },
                move |job| {
                    let _ = std::thread::spawn(move || {
                        if delay_ms > 0 {
                            std::thread::sleep(Duration::from_millis(delay_ms));
                        }
                        job.execute_on_main(|op| op());
                    });
                },
            );

            assert_eq!(
                off_main_execs.load(Ordering::Acquire),
                0,
                "round {round}: closure ran on background caller thread"
            );
            let count = main_execs.load(Ordering::Acquire);
            assert!(
                count <= 1,
                "round {round}: closure ran more than once ({count})"
            );
            if let Some(val) = outcome {
                assert_eq!(val, round);
                assert_eq!(count, 1);
            }
        }
    }

    #[test]
    fn counterexample_confidential_macos_write_uses_current_host_only_and_single_atomic_item() {
        let secret = plan_macos_pasteboard_write(false, ClipboardSensitivity::Confidential);
        assert_eq!(
            secret.prepare_options,
            NS_PASTEBOARD_CONTENTS_CURRENT_HOST_ONLY
        );
        assert!(!secret.call_clear_contents_after_prepare);
        assert!(secret.use_single_pasteboard_item);
        assert!(secret.attach_confidential_markers);

        let standard = plan_macos_pasteboard_write(false, ClipboardSensitivity::Standard);
        assert_eq!(
            standard.prepare_options,
            NS_PASTEBOARD_CONTENTS_OPTIONS_NONE
        );
        assert!(!standard.call_clear_contents_after_prepare);
        assert!(standard.use_single_pasteboard_item);
        assert!(!standard.attach_confidential_markers);
    }

    proptest! {
        #[test]
        fn property_macos_pasteboard_write_plan_and_objc_bool_roundtrip(
            is_file_list in any::<bool>(),
            is_confidential in any::<bool>(),
            raw_i8 in any::<i8>(),
        ) {
            let ob = ObjcBool::from_bool(is_confidential);
            prop_assert_eq!(ob.into_bool(), is_confidential);
            prop_assert_eq!(ObjcBool::signed_char_to_bool(raw_i8), raw_i8 != 0);

            let sens = if is_confidential {
                ClipboardSensitivity::Confidential
            } else {
                ClipboardSensitivity::Standard
            };
            let plan = plan_macos_pasteboard_write(is_file_list, sens);
            prop_assert!(!plan.call_clear_contents_after_prepare);
            prop_assert_eq!(plan.use_single_pasteboard_item, !is_file_list);
            prop_assert_eq!(plan.attach_confidential_markers, is_confidential);
        }
    }

    #[test]
    fn counterexample_stalled_claimed_main_queue_job_returns_none_within_bounded_timeout() {
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel::<()>(1);
        let start = std::time::Instant::now();

        let res = run_main_queue_handoff_bounded(
            Duration::from_millis(25),
            move || {
                let _ = started_tx.send(());
                let _ = release_rx.recv_timeout(Duration::from_secs(2));
                42u32
            },
            move |job| {
                let _ = std::thread::spawn(move || {
                    job.execute_on_main(|f| f());
                });
                let _ = started_rx.recv_timeout(Duration::from_secs(1));
            },
        );
        let elapsed = start.elapsed();
        let _ = release_tx.send(());

        assert_eq!(res, None, "stalled claimed main-thread job must time out");
        assert!(
            elapsed < Duration::from_secs(1),
            "bounded handoff took too long: {elapsed:?}"
        );
    }
}
