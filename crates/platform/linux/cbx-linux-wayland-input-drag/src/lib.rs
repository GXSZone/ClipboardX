#![allow(unsafe_code)]

//! Linux Wayland L2 micro-crate (`PL-05` + `PL-06`): explicit copy-only fallback on
//! restricted Wayland sessions (never blindly injecting keystrokes).

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};

/// Linux Wayland input & drag backend.
#[derive(Debug, Default)]
pub struct LinuxWaylandInputDragBackend;

impl LinuxWaylandInputDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl InputAndHotkeyBackend for LinuxWaylandInputDragBackend {
    fn is_hotkey_modifier_held(&self, _: &str) -> bool {
        false
    }
    fn is_hotkey_main_key_held(&self, _: &str) -> bool {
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
        true
    }
    fn simulate_paste(&self, _: PasteShortcut) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Wayland compositor restricts synthetic paste; copied to clipboard".to_owned(),
        ))
    }
    fn simulate_key_tap(&self, _: SimulatedKey) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Wayland compositor restricts synthetic key taps".to_owned(),
        ))
    }
    fn register_hotkeys(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        Ok(HotkeyRegistrationGuard::noop())
    }
}

impl NativeDragBackend for LinuxWaylandInputDragBackend {
    fn start_native_drag(&self, _: &NativeDragData) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }
}
