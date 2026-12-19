//! Zero-GUI authoritative host primitives shared directly by both `clipboardx-daemon` and
//! `clipboardx` without UI-toolkit imports or fake module shims.

pub(crate) mod background_workers;
pub(crate) mod confidential_scrubber;
pub(crate) mod quick_paste;
pub mod storage_worker;

use std::sync::Arc;
use std::time::Duration;

/// Callback invoked by zero-GUI background workers whenever persisted history changes.
pub(crate) type HistoryUpdatedHook = Arc<dyn Fn() + Send + Sync>;

/// Initial delay before the first automatic update check after process startup.
pub(crate) const UPDATE_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(15);
/// Retry delay when the initial startup update check fails (for example offline network).
pub(crate) const UPDATE_CHECK_RETRY_DELAY: Duration = Duration::from_secs(180);
/// Steady-state interval between automatic zero-telemetry update checks across single- and
/// dual-process runtimes.
pub(crate) const UPDATE_CHECK_PERIODIC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Returns a no-op [`HistoryUpdatedHook`] for headless hosts that observe updates via engine wakeup.
pub(crate) fn noop_history_updated_hook() -> HistoryUpdatedHook {
    Arc::new(|| {})
}
