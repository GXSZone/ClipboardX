//! Zero-GUI authoritative host primitives shared directly by both `clipboardx-daemon` and
//! `clipboardx` without UI-toolkit imports or fake module shims.

pub mod background_workers;
pub mod confidential_scrubber;
pub mod quick_paste;
pub mod storage_worker;

use std::sync::Arc;
use std::time::Duration;

/// Callback invoked by zero-GUI background workers whenever persisted history changes.
pub type HistoryUpdatedHook = Arc<dyn Fn() + Send + Sync>;

/// Initial delay before the first automatic update check after process startup.
pub const UPDATE_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(15);
/// Retry delay when the initial startup update check fails (for example offline network).
pub const UPDATE_CHECK_RETRY_DELAY: Duration = Duration::from_secs(180);
/// Steady-state interval between automatic zero-telemetry update checks across single- and
/// dual-process runtimes.
pub const UPDATE_CHECK_PERIODIC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// Returns a no-op [`HistoryUpdatedHook`] for headless hosts that observe updates via engine wakeup.
pub fn noop_history_updated_hook() -> HistoryUpdatedHook {
    Arc::new(|| {})
}
