#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

//! Linux X11: native `dlopen("libXtst.so.6")` synthetic key injection (`Ctrl+V` / `Ctrl+Shift+V` /
//! `Tab` / `Enter`), physical key & pointer polling, X11 global hotkeys, and XDND v5 native drag-out
//! isolated completely from Wayland.

pub mod keymap;
#[cfg(target_os = "linux")]
mod x11_input;
pub mod xdnd;

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};

pub use keymap::{EVDEV_FALLBACK_V_KEYCODE, plan_x11_paste_sequence, resolve_v_keycode};
pub use xdnd::{XDND_DROP_FINISH_TIMEOUT, pack_xdnd_position_xy};

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_model::{PlatformError, SimulatedKey};
    use cbx_plat_input::{HotkeyCallback, HotkeyRegistrationGuard, PasteShortcut};

    pub fn is_hotkey_modifier_held(_spec: &str) -> bool {
        false
    }
    pub fn is_hotkey_main_key_held(_spec: &str) -> bool {
        false
    }
    pub fn are_any_modifiers_held() -> bool {
        false
    }
    pub fn is_left_mouse_button_down() -> bool {
        false
    }
    pub fn is_any_mouse_button_down() -> bool {
        false
    }
    pub fn simulate_paste(_shortcut: PasteShortcut) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Linux X11".to_owned()))
    }
    pub fn simulate_key_tap(_key: SimulatedKey) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Linux X11".to_owned()))
    }
    pub fn register_hotkeys(
        _toggle: &str,
        _compact: &str,
        _pause: &str,
        _callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        Ok(HotkeyRegistrationGuard::noop())
    }
}

#[cfg(target_os = "linux")]
use x11_input as imp;

/// Linux X11 input simulation, global hotkey, and XDND native drag-out backend.
#[derive(Debug, Default)]
pub struct LinuxX11InputDragBackend;

impl LinuxX11InputDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl InputAndHotkeyBackend for LinuxX11InputDragBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        imp::is_hotkey_modifier_held(hotkey_spec)
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        imp::is_hotkey_main_key_held(hotkey_spec)
    }

    fn are_any_modifiers_held(&self) -> bool {
        imp::are_any_modifiers_held()
    }

    fn is_left_mouse_button_down(&self) -> bool {
        imp::is_left_mouse_button_down()
    }

    fn is_any_mouse_button_down(&self) -> bool {
        imp::is_any_mouse_button_down()
    }

    fn is_accessibility_trusted(&self) -> bool {
        true
    }

    fn simulate_paste(&self, shortcut: PasteShortcut) -> Result<(), PlatformError> {
        imp::simulate_paste(shortcut)
    }

    fn simulate_key_tap(&self, key: SimulatedKey) -> Result<(), PlatformError> {
        imp::simulate_key_tap(key)
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        imp::register_hotkeys(toggle_spec, compact_spec, pause_spec, callback)
    }
}

impl NativeDragBackend for LinuxX11InputDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        xdnd::start_native_drag(data)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::keymap::{x11_keymap_has_keycode, x11_keysym_for_main_key};

    #[test]
    fn paste_planner_and_evdev_v_fallback_release_modifiers_in_lifo_order() {
        assert_eq!(resolve_v_keycode(0), EVDEV_FALLBACK_V_KEYCODE);
        assert_eq!(resolve_v_keycode(0), 55);
        assert_eq!(resolve_v_keycode(61), 61);

        assert_eq!(
            plan_x11_paste_sequence(PasteShortcut::Standard, 37, None, 55),
            vec![(37, true), (55, true), (55, false), (37, false)]
        );
        assert_eq!(
            plan_x11_paste_sequence(PasteShortcut::CtrlShiftV, 37, Some(50), 55),
            vec![
                (37, true),
                (50, true),
                (55, true),
                (55, false),
                (50, false),
                (37, false),
            ]
        );

        let mut km = [0u8; 32];
        km[55 / 8] |= 1 << (55 % 8);
        assert!(x11_keymap_has_keycode(&km, 55));
        assert!(!x11_keymap_has_keycode(&km, 0));
        assert_eq!(x11_keysym_for_main_key("v"), Some(0x0076));
        assert_eq!(x11_keysym_for_main_key("\\"), Some(0x005C));
    }

    #[test]
    fn xdnd_position_packing_and_empty_drag_cancellation_behave_safely() {
        assert_eq!(pack_xdnd_position_xy(1920, 1080), (1920u32 << 16) | 1080);
        assert_eq!(pack_xdnd_position_xy(-120, -45), 0);
        assert_eq!(pack_xdnd_position_xy(70_000, 99_999), 0xFFFF_FFFF);
        assert_eq!(XDND_DROP_FINISH_TIMEOUT, Duration::from_millis(2_500));

        let backend = LinuxX11InputDragBackend::new();
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text(String::new())),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Files(Vec::new())),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::ImagePng {
                png_bytes: Vec::new(),
                suggested_file_name: "empty.png".to_owned(),
            }),
            NativeDragOutcome::Cancelled
        );
    }
}
