#![forbid(unsafe_code)]

//! Linux Wayland: graceful input, global hotkey, and native drag-out adapter isolated from X11.
//!
//! Restricted Wayland compositors prohibit arbitrary synthetic keystroke injection and global
//! keyboard grabs from unprivileged desktop clients. Rather than panicking or silently injecting
//! keystrokes, every restricted operation returns an explicit unsupported/degraded capability
//! outcome so callers switch cleanly to copy-only mode and compositor-bound toggle shortcuts.

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_drag::{NativeDragBackend, NativeDragData, NativeDragOutcome};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
    parse_hotkey_spec,
};

/// Explicit capability boundary summary for Wayland input, global hotkeys, and drag-out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaylandInputCapabilities {
    pub supports_synthetic_paste: bool,
    pub supports_global_hotkey_grab: bool,
    pub supports_native_drag_out: bool,
}

/// Authoritative restricted capability boundary constants for pure Wayland sessions.
pub const WAYLAND_INPUT_CAPABILITIES: WaylandInputCapabilities = WaylandInputCapabilities {
    supports_synthetic_paste: false,
    supports_global_hotkey_grab: false,
    supports_native_drag_out: false,
};

/// Linux Wayland input, hotkey, and drag backend.
#[derive(Debug, Default)]
pub struct LinuxWaylandInputDragBackend;

impl LinuxWaylandInputDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl InputAndHotkeyBackend for LinuxWaylandInputDragBackend {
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
        true
    }

    fn simulate_paste(&self, _shortcut: PasteShortcut) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Wayland compositor restricts synthetic paste; copied to clipboard".to_owned(),
        ))
    }

    fn simulate_key_tap(&self, _key: SimulatedKey) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Wayland compositor restricts synthetic key taps".to_owned(),
        ))
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        _callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        let valid_count = [toggle_spec, compact_spec, pause_spec]
            .into_iter()
            .filter(|spec| parse_hotkey_spec(spec).is_some())
            .count();
        tracing::info!(
            valid_specs = valid_count,
            "Wayland session uses compositor-managed shortcut bindings; global grab degraded to noop"
        );
        Ok(HotkeyRegistrationGuard::noop())
    }
}

impl NativeDragBackend for LinuxWaylandInputDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        match data {
            NativeDragData::Text(text) if text.is_empty() => NativeDragOutcome::Cancelled,
            NativeDragData::Files(paths) if paths.iter().all(|p| p.as_os_str().is_empty()) => {
                NativeDragOutcome::Cancelled
            }
            NativeDragData::ImagePng { png_bytes, .. } if png_bytes.is_empty() => {
                NativeDragOutcome::Cancelled
            }
            _ => NativeDragOutcome::Unsupported,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn wayland_input_drag_returns_explicit_restricted_outcomes_without_panicking() {
        const {
            assert!(!WAYLAND_INPUT_CAPABILITIES.supports_synthetic_paste);
            assert!(!WAYLAND_INPUT_CAPABILITIES.supports_global_hotkey_grab);
            assert!(!WAYLAND_INPUT_CAPABILITIES.supports_native_drag_out);
        }

        let backend = LinuxWaylandInputDragBackend::new();
        assert!(backend.is_accessibility_trusted());
        assert!(!backend.is_hotkey_modifier_held("Alt+V"));
        assert!(!backend.are_any_modifiers_held());

        assert!(matches!(
            backend.simulate_paste(PasteShortcut::Standard),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(matches!(
            backend.simulate_paste(PasteShortcut::CtrlShiftV),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(matches!(
            backend.simulate_key_tap(SimulatedKey::Tab),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(matches!(
            backend.simulate_key_tap(SimulatedKey::Enter),
            Err(PlatformError::Unsupported(_))
        ));

        let guard = backend.register_hotkeys("Alt+V", "Ctrl+\\", "Ctrl+Alt+P", Box::new(|_| {}));
        assert!(guard.is_ok());

        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text(String::new())),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Files(Vec::new())),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text("hello".to_owned())),
            NativeDragOutcome::Unsupported
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Files(vec![PathBuf::from("/tmp/a.txt")])),
            NativeDragOutcome::Unsupported
        );
    }
}
