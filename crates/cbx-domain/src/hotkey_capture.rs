//! Short-lived hotkey recording sessions used by the settings shortcut editor.

/// Events emitted by a short-lived Settings hotkey capture session (e.g. Windows `WH_KEYBOARD_LL`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapturedHotkeyEvent {
    Cancelled,
    MissingModifier,
    ReservedBlocked(String),
    Unsupported(String),
    Captured(String),
}
/// Short-lived Settings hotkey recording subscription handle.
pub trait HotkeyCaptureSubscription {
    fn try_recv(&self) -> Option<CapturedHotkeyEvent>;
}
