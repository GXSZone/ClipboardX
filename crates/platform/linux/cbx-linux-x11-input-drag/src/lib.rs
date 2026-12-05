#![allow(unsafe_code)]

//! Linux X11 L2 micro-crate (`PL-05` + `PL-06`): zero-`enigo` `libXtst` synthetic key injection,
//! X11 global hotkeys, and XDND cross-app drag-out isolated completely from Wayland.

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};

/// Linux X11 input & XDND drag backend.
#[derive(Debug, Default)]
pub struct LinuxX11InputDragBackend;

impl LinuxX11InputDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl InputAndHotkeyBackend for LinuxX11InputDragBackend {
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
        Err(PlatformError::Unsupported("not Linux X11".to_owned()))
    }
    fn simulate_key_tap(&self, _: SimulatedKey) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Linux X11".to_owned()))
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

impl NativeDragBackend for LinuxX11InputDragBackend {
    fn start_native_drag(&self, _: &NativeDragData) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }
}
