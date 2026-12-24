//! Clipboard capture state and the remembered foreground target.
use cbx_domain::ForegroundWindowToken;

/// Pause, ignore-next-copy and foreground-window tracking.
pub trait CapturePort {
    /// Toggles capture pause; returns the new paused state.
    fn toggle_pause(&self) -> bool;
    /// Whether capture is paused.
    fn is_paused(&self) -> bool;
    /// Skips the next clipboard change.
    fn ignore_next_copy(&self);
    /// Whether the next clipboard change will be skipped.
    fn is_ignore_next_copy_armed(&self) -> bool;
    /// Applies a pause change that originated elsewhere without echoing it back.
    fn sync_remote_paused_state(&self, paused: bool);
    /// Applies an ignore-next-copy change that originated elsewhere without echoing it back.
    fn sync_remote_ignore_next_copy(&self, armed: bool);
    /// Records the current foreground window as the paste target.
    fn remember_foreground_window(&self);
    /// Paste target recorded by [`CapturePort::remember_foreground_window`].
    fn current_foreground_target(&self) -> Option<ForegroundWindowToken>;
    /// Application name of the recorded paste target.
    fn last_foreground_app_name(&self) -> Option<String>;
}
