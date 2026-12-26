//! Narrow shell-controller coordination port for trigger state transitions, UI event/tray queues,
//! tray lifecycle, wakeup hooks, and degraded-worker supervision.
//!
//! Concrete runtime types (`AppRuntime`) implement this trait in `cbx-host` so `ShellController`
//! operates strictly against narrow traits without holding `AppRuntime` or locking internal mutexes.

use std::sync::Arc;
use std::time::Instant;

use cbx_domain::{HotkeyEventKind, HotkeyTriggerMode, TrayAction};

use super::UiEvent;

/// Visibility decision produced by the global hotkey trigger state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyTriggerDecision {
    None,
    Show,
    Hide,
}

/// Host coordination port used exclusively by the top-level shell controller.
pub trait ShellControlPort {
    /// Drains queued UI events posted from background threads.
    fn drain_ui_events(&self) -> Vec<UiEvent>;
    /// Installs the wakeup callback invoked when new UI events arrive off the UI thread.
    fn set_ui_wakeup(&self, wakeup: Arc<dyn Fn() + Send + Sync>);
    /// Polls the next pending tray action, if any.
    fn poll_tray_action(&self) -> Option<TrayAction>;
    /// Whether the OS tray icon is currently active.
    fn has_tray(&self) -> bool;
    /// Attempts to create the OS tray icon; returns `true` when active.
    fn ensure_tray_created(&self) -> bool;
    /// Destroys the active OS tray icon, if any.
    fn destroy_tray(&self);
    /// Synchronizes localized tray menu labels with live runtime state.
    fn sync_tray_labels(&self);
    /// Whether any background supervisor is degraded and awaiting retry.
    fn has_degraded_background_supervisors(&self) -> bool;
    /// Polls degraded background supervisors for recovery; returns `true` when any recovered.
    fn poll_background_supervisors(&self) -> bool;

    /// Marks the global hotkey trigger state machine hidden.
    fn trigger_mark_hidden(&self);
    /// Marks the global hotkey trigger state machine shown.
    fn trigger_mark_shown(&self);
    /// Marks that the user interacted with the panel during the current trigger session.
    fn trigger_mark_interacted(&self);
    /// Returns `(needs_modifier_polling, active_session)` from the hotkey trigger state machine.
    fn trigger_hold_watch_state(&self) -> (bool, Option<u64>);
    /// Returns the currently active hotkey trigger session id, if any.
    fn trigger_active_session(&self) -> Option<u64>;
    /// Disarms any active hold-to-peek trigger session when OS key-up observation is unavailable.
    fn trigger_disarm_hold_session(&self);
    /// Polls the next queued global hotkey event together with its trigger state decision.
    fn poll_hotkey_tick(
        &self,
        panel_visible: bool,
    ) -> (Option<HotkeyEventKind>, HotkeyTriggerDecision);
    /// Evaluates a physical hotkey release event for `session`.
    fn trigger_on_hotkey_release(
        &self,
        session: u64,
        mode: HotkeyTriggerMode,
        main_key_held: bool,
        modifier_held: bool,
        hold_threshold_ms: u64,
        occurred_at: Instant,
    ) -> HotkeyTriggerDecision;
}
