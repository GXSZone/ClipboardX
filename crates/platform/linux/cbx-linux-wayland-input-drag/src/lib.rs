#![forbid(unsafe_code)]

//! Pure-safe Linux native Wayland [`InputBackend`] and [`DragBackend`] implementations.
//!
//! Native Wayland compositors prohibit unauthorized global synthetic input injection, unprivileged
//! global key grabs, and detached background drag-out loops. These backends report structured
//! [`PlatformError::Unsupported`] diagnostics (notifying `on_issue` during hotkey registration)
//! and [`NativeDragOutcome::Unsupported`].

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_drag::{DragBackend, NativeDragData, NativeDragOutcome};
use cbx_plat_input::{
    HotkeyRegistrationIssue, HotkeyRegistrationIssueCallback, HotkeySubscription, InputBackend,
    PasteShortcut,
};

const WAYLAND_HOTKEY_LIMITATION_REASON: &str = "Wayland compositor blocks unprivileged global hotkey grabs; bind `clipboardx --toggle` in your desktop shortcut settings";

/// Isolated pure-safe Linux native Wayland input and hotkey backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxWaylandInputBackend;

impl LinuxWaylandInputBackend {
    pub const fn new() -> Self {
        Self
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
    use std::sync::{Arc, Mutex};

    use super::*;

    #[test]
    fn wayland_input_and_drag_report_explicit_unsupported_outcomes_and_issue_diagnostics() {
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
