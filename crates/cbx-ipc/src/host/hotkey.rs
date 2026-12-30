//! Global shortcut bindings and the settings shortcut recorder.
use cbx_domain::{HotkeyCaptureSubscription, QuickPasteHotkeyPrefix};

/// Identifies one of the five configurable global shortcut bindings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeySlot {
    Toggle,
    Favorites,
    Compact,
    Pause,
    QueueAdvance,
}

/// Shortcut registration, validation and recording.
pub trait HotkeyPort {
    /// Rebinds `slot` to `new_spec`; the error is a user-facing message.
    fn update_hotkey(&self, slot: HotkeySlot, new_spec: String) -> Result<(), String>;
    /// Restores every binding to its platform default.
    fn reset_default_hotkeys(&self) -> Result<(), String>;
    /// Changes the modifier prefix of the `1..=9` quick-paste shortcuts.
    fn update_quick_paste_hotkey_prefix(
        &self,
        next_prefix: QuickPasteHotkeyPrefix,
    ) -> Result<(), String>;
    /// Whether the low-level keyboard hook (used for Win+V takeover) is installed.
    fn is_hotkey_hook_active(&self) -> bool;
    /// Last registration problem to show next to the bindings.
    fn last_hotkey_issue(&self) -> Option<String>;
    /// Starts recording the next key chord; `None` when the platform cannot record.
    fn start_hotkey_capture(&self) -> Option<Box<dyn HotkeyCaptureSubscription>>;
    /// Whether `spec` is reserved by the OS and cannot be registered.
    fn is_reserved_system_hotkey(&self, spec: &str) -> bool;
    /// Whether `spec` parses as a shortcut this platform can register.
    fn is_valid_hotkey_spec(&self, spec: &str) -> bool;
}
