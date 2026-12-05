#![allow(unsafe_code)]

//! macOS thread-safe CoreGraphics (`CGEvent`) synthetic `Cmd+V` / `Tab` / `Enter` injection
//! (strictly zero `enigo`), `AXIsProcessTrusted` Accessibility probing, Secure Event Input
//! detection, and global hotkey registration.

mod keymap;

#[cfg(target_os = "macos")]
mod cgevent;

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};

pub use keymap::{
    MACOS_VK_ANSI_V, MACOS_VK_ESCAPE, MACOS_VK_RETURN, MACOS_VK_SPACE, MACOS_VK_TAB,
    map_key_to_macos_vk,
};

/// CoreGraphics generic Command modifier mask (`kCGEventFlagMaskCommand` / `NX_COMMANDMASK`).
pub const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

/// Device-dependent Left Command modifier bit (`NX_DEVICELCMDKEYMASK`).
///
/// Remote desktop and virtualization clients inspect device-level left/right modifier bits
/// alongside `kCGEventFlagMaskCommand`; including this bit ensures synthetic `Cmd+V` is
/// recognized reliably across both native apps and remote sessions.
pub const K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND: u64 = 0x0000_0008;

/// CoreGraphics local-event filter bit permitting local mouse events during suppression.
pub const K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS: u32 = 0x0000_0001;
/// CoreGraphics local-event filter bit permitting local keyboard events during suppression.
pub const K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_KEYBOARD_EVENTS: u32 = 0x0000_0002;
/// CoreGraphics local-event filter bit permitting system-defined events during suppression.
pub const K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS: u32 = 0x0000_0004;

/// CoreGraphics suppression state covering the post-event suppression interval (`0`).
pub const K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL: u32 = 0;
/// CoreGraphics suppression state active during remote mouse drag (`1`).
pub const K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG: u32 = 1;

/// Returns the CoreGraphics modifier flags for synthetic `Cmd+V` pasting.
pub const fn paste_command_event_flags() -> u64 {
    K_CG_EVENT_FLAG_MASK_COMMAND | K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND
}

/// Returns the CoreGraphics local-event filter mask applied while posting synthetic paste events.
///
/// Permits local mouse and system-defined events while suppressing local keyboard events to
/// prevent physical key or remote-desktop input crosstalk during synthetic `Cmd+V` injection.
pub const fn paste_local_events_filter_mask() -> u32 {
    K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS
        | K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS
}

/// macOS CoreGraphics input and global hotkey backend.
#[derive(Debug, Default)]
pub struct MacosInputBackend;

impl MacosInputBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl InputAndHotkeyBackend for MacosInputBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::is_hotkey_modifier_held(hotkey_spec)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = hotkey_spec;
            false
        }
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::is_hotkey_main_key_held(hotkey_spec)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = hotkey_spec;
            false
        }
    }

    fn are_any_modifiers_held(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::are_any_modifiers_held()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn is_left_mouse_button_down(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::is_left_mouse_button_down()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn is_any_mouse_button_down(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::is_any_mouse_button_down()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn is_accessibility_trusted(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::is_accessibility_trusted()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn is_secure_event_input_enabled(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            cgevent::is_secure_event_input_enabled()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn simulate_paste(&self, shortcut: PasteShortcut) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            cgevent::simulate_paste(shortcut)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = shortcut;
            Err(PlatformError::AccessibilityPermissionDenied)
        }
    }

    fn simulate_key_tap(&self, key: SimulatedKey) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            cgevent::simulate_key_tap(key)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = key;
            Err(PlatformError::AccessibilityPermissionDenied)
        }
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            cgevent::register_hotkeys(toggle_spec, compact_spec, pause_spec, callback)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (toggle_spec, compact_spec, pause_spec, callback);
            Ok(HotkeyRegistrationGuard::noop())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paste_command_flags_include_command_and_device_left_command_bit() {
        let flags = paste_command_event_flags();
        assert_eq!(flags, 0x0010_0008);
        assert_ne!(flags & K_CG_EVENT_FLAG_MASK_COMMAND, 0);
        assert_ne!(flags & K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND, 0);
    }

    #[test]
    fn paste_local_events_filter_suppresses_local_keyboard_events() {
        let filter = paste_local_events_filter_mask();
        assert_eq!(
            filter & K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_KEYBOARD_EVENTS,
            0
        );
        assert_ne!(filter & K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS, 0);
        assert_ne!(
            filter & K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS,
            0
        );
    }
}
