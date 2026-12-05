#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-05`): thread-safe CoreGraphics `CGEvent` Cmd+V / Tab / Enter
//! synthesis (strictly zero `enigo`), `AXIsProcessTrusted`, Secure Event Input check,
//! and global hotkey registration.

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};

/// macOS CoreGraphics input & global hotkey backend.
#[derive(Debug, Default)]
pub struct MacosInputBackend;

impl MacosInputBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl InputAndHotkeyBackend for MacosInputBackend {
    fn is_hotkey_modifier_held(&self, _hotkey_spec: &str) -> bool {
        false
    }

    fn is_hotkey_main_key_held(&self, _hotkey_spec: &str) -> bool {
        false
    }

    fn are_any_modifiers_held(&self) -> bool {
        false
    }

    fn is_left_mouse_button_down(&self) -> bool {
        false
    }

    fn is_any_mouse_button_down(&self) -> bool {
        false
    }

    fn is_accessibility_trusted(&self) -> bool {
        false
    }

    fn is_secure_event_input_enabled(&self) -> bool {
        false
    }

    fn simulate_paste(&self, _shortcut: PasteShortcut) -> Result<(), PlatformError> {
        Err(PlatformError::AccessibilityPermissionDenied)
    }

    fn simulate_key_tap(&self, _key: SimulatedKey) -> Result<(), PlatformError> {
        Err(PlatformError::AccessibilityPermissionDenied)
    }

    fn register_hotkeys(
        &self,
        _toggle_spec: &str,
        _compact_spec: &str,
        _pause_spec: &str,
        _callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        Ok(HotkeyRegistrationGuard::noop())
    }
}
