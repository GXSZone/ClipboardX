//! Pure-safe Linux native Wayland [`InputBackend`] and [`DragBackend`] implementations.
//!
//! Integrates cancellable D-Bus XDG Desktop Portal `org.freedesktop.portal.GlobalShortcuts`
//! sessions for Wayland global hotkeys (with `Activated`/`Deactivated` hold-state tracking and
//! partial-slot or user-cancellation diagnostics via [`HotkeyRegistrationIssueCallback`]), while
//! degrading cleanly with structured [`PlatformError::Unsupported`] diagnostics when the compositor
//! lacks `GlobalShortcuts` Portal support.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_platform_shared::{
    DragBackend, HotkeyRegistrationIssue, HotkeyRegistrationIssueCallback, HotkeySubscription,
    InputBackend, NativeDragData, NativeDragOutcome, PasteShortcut,
};

pub use crate::ffi::portal::{
    PORTAL_SHORTCUT_ID_COMPACT, PORTAL_SHORTCUT_ID_PAUSE, PORTAL_SHORTCUT_ID_TOGGLE,
    evaluate_portal_bound_shortcuts, map_portal_shortcut_signal, sanitize_dbus_sender_token,
    to_xdg_portal_preferred_trigger,
};

const WAYLAND_HOTKEY_LIMITATION_REASON: &str = "Wayland compositor lacks GlobalShortcuts portal support; bind `clipboardx --toggle` in your desktop shortcut settings";

/// Isolated pure-safe Linux native Wayland input and XDG Portal hotkey backend.
#[derive(Debug, Clone)]
pub struct LinuxWaylandInputBackend {
    toggle_held: Arc<AtomicBool>,
}

impl Default for LinuxWaylandInputBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxWaylandInputBackend {
    pub fn new() -> Self {
        Self {
            toggle_held: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// Isolated pure-safe Linux native Wayland drag-out backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxWaylandDragBackend;

impl LinuxWaylandDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

fn shortcut_for_requested_slot<'a>(
    toggle_spec: &'a str,
    compact_spec: &'a str,
    pause_spec: &'a str,
    required_slot: Option<HotkeyEventKind>,
) -> &'a str {
    match required_slot {
        Some(HotkeyEventKind::TogglePanelPressed | HotkeyEventKind::TogglePanelReleased) | None => {
            toggle_spec
        }
        Some(HotkeyEventKind::ToggleCompactPressed) => compact_spec,
        Some(HotkeyEventKind::TogglePausePressed) => pause_spec,
    }
}

impl InputBackend for LinuxWaylandInputBackend {
    fn is_hotkey_modifier_held(&self, _hotkey_spec: &str) -> bool {
        self.toggle_held.load(Ordering::Acquire)
    }

    fn is_hotkey_main_key_held(&self, _hotkey_spec: &str) -> bool {
        self.toggle_held.load(Ordering::Acquire)
    }

    fn are_any_modifiers_held(&self) -> bool {
        self.toggle_held.load(Ordering::Acquire)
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

    fn send_native_paste_with_shortcut(
        &self,
        _shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        Some(Err(PlatformError::Unsupported(
            "Wayland compositor blocks unauthorized global synthetic paste".to_owned(),
        )))
    }

    fn send_native_key_tap(&self, _key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        Some(Err(PlatformError::Unsupported(
            "Wayland compositor blocks unauthorized global synthetic key taps".to_owned(),
        )))
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        if toggle_spec.trim().eq_ignore_ascii_case(compact_spec.trim())
            || toggle_spec.trim().eq_ignore_ascii_case(pause_spec.trim())
            || compact_spec.trim().eq_ignore_ascii_case(pause_spec.trim())
        {
            return Err(PlatformError::Hotkey(
                "duplicate shortcut assigned to multiple actions".to_owned(),
            ));
        }

        #[cfg(target_os = "linux")]
        {
            match crate::ffi::portal::try_register_portal_hotkeys(
                toggle_spec,
                compact_spec,
                pause_spec,
                required_slot,
                Arc::clone(&self.toggle_held),
                Arc::clone(&on_issue),
            ) {
                Ok(sub) => return Ok(sub),
                Err(PlatformError::Hotkey(err)) => return Err(PlatformError::Hotkey(err)),
                Err(PlatformError::Unsupported(_)) => {}
                Err(other) => return Err(other),
            }
        }

        let shortcut =
            shortcut_for_requested_slot(toggle_spec, compact_spec, pause_spec, required_slot);
        let reason = WAYLAND_HOTKEY_LIMITATION_REASON.to_owned();
        on_issue(HotkeyRegistrationIssue {
            slot: required_slot,
            shortcut: shortcut.to_owned(),
            reason: reason.clone(),
        });
        Err(PlatformError::Unsupported(reason))
    }
}

impl DragBackend for LinuxWaylandDragBackend {
    fn start_native_drag(&self, _data: &NativeDragData) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn portal_trigger_formatting_signal_mapping_and_partial_bind_diagnostics_work() {
        assert_eq!(sanitize_dbus_sender_token(":1.204"), "1_204");
        assert_eq!(
            to_xdg_portal_preferred_trigger("Alt+V"),
            Some("ALT+v".to_owned())
        );
        assert_eq!(
            to_xdg_portal_preferred_trigger("Ctrl+\\"),
            Some("CTRL+backslash".to_owned())
        );
        assert_eq!(
            to_xdg_portal_preferred_trigger("Win+Shift+P"),
            Some("LOGO+SHIFT+p".to_owned())
        );
        assert_eq!(to_xdg_portal_preferred_trigger("Win+L"), None);
        assert_eq!(to_xdg_portal_preferred_trigger("V"), None);

        assert_eq!(
            map_portal_shortcut_signal("toggle_panel", true),
            Some(HotkeyEventKind::TogglePanelPressed)
        );
        assert_eq!(
            map_portal_shortcut_signal("toggle_panel", false),
            Some(HotkeyEventKind::TogglePanelReleased)
        );
        assert_eq!(
            map_portal_shortcut_signal("toggle_compact", true),
            Some(HotkeyEventKind::ToggleCompactPressed)
        );
        assert_eq!(map_portal_shortcut_signal("toggle_compact", false), None);

        let requested = [
            ("toggle_panel", HotkeyEventKind::TogglePanelPressed, "Alt+V"),
            (
                "toggle_compact",
                HotkeyEventKind::ToggleCompactPressed,
                "Ctrl+\\",
            ),
            (
                "toggle_pause",
                HotkeyEventKind::TogglePausePressed,
                "Ctrl+Alt+P",
            ),
        ];

        let partial =
            evaluate_portal_bound_shortcuts(&requested, &["toggle_panel", "toggle_compact"], 0);
        assert!(partial.is_ok());
        if let Ok(issues) = partial {
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].slot, Some(HotkeyEventKind::TogglePausePressed));
            assert_eq!(issues[0].shortcut, "Ctrl+Alt+P");
        }

        let cancelled = evaluate_portal_bound_shortcuts(&requested, &["toggle_panel"], 1);
        assert!(cancelled.is_err());
    }

    #[test]
    fn wayland_input_and_drag_degrade_cleanly_when_portal_is_absent() {
        let input = LinuxWaylandInputBackend::new();
        assert!(!input.is_hotkey_modifier_held("Alt+V"));
        assert!(!input.is_hotkey_main_key_held("Alt+V"));
        assert!(!input.are_any_modifiers_held());
        assert!(!input.is_left_mouse_button_down());
        assert!(!input.is_any_mouse_button_down());
        assert!(input.is_accessibility_trusted());
        assert!(matches!(
            input.send_native_paste(),
            Some(Err(PlatformError::Unsupported(_)))
        ));
        assert!(matches!(
            input.send_native_paste_with_shortcut(PasteShortcut::CtrlShiftV),
            Some(Err(PlatformError::Unsupported(_)))
        ));
        assert!(matches!(
            input.send_native_key_tap(SimulatedKey::Tab),
            Some(Err(PlatformError::Unsupported(_)))
        ));

        let issues = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&issues);
        let cb: HotkeyRegistrationIssueCallback = Arc::new(move |issue| {
            if let Ok(mut g) = sink.lock() {
                g.push(issue);
            }
        });

        let reg_res = input.register_hotkeys(
            "Alt+V",
            "Ctrl+\\",
            "Ctrl+Alt+P",
            Some(HotkeyEventKind::ToggleCompactPressed),
            cb,
        );
        assert!(matches!(reg_res, Err(PlatformError::Unsupported(_))));
        let recorded = issues.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            recorded[0].slot,
            Some(HotkeyEventKind::ToggleCompactPressed)
        );
        assert_eq!(recorded[0].shortcut, "Ctrl+\\");

        let drag = LinuxWaylandDragBackend::new();
        assert_eq!(
            drag.start_native_drag(&NativeDragData::Text("hello".to_owned())),
            NativeDragOutcome::Unsupported
        );
        assert_eq!(
            drag.start_native_drag(&NativeDragData::Files(vec![PathBuf::from("/tmp/a.png")])),
            NativeDragOutcome::Unsupported
        );
    }
}
