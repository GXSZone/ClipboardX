#![forbid(unsafe_code)]

//! Pure-safe Linux native Wayland [`InputBackend`] and [`DragBackend`] implementations.
//!
//! Integrates cancellable D-Bus XDG Desktop Portal `org.freedesktop.portal.GlobalShortcuts`
//! sessions for Wayland global hotkeys (with `Activated`/`Deactivated` hold-state tracking and
//! partial-slot or user-cancellation diagnostics via [`HotkeyRegistrationIssueCallback`]), while
//! degrading cleanly with structured [`PlatformError::Unsupported`] diagnostics when the compositor
//! lacks `GlobalShortcuts` Portal support.

#[cfg(target_os = "linux")]
mod portal;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_drag::{DragBackend, NativeDragData, NativeDragOutcome};
use cbx_plat_input::{
    CanonicalKey, HotkeyRegistrationIssue, HotkeyRegistrationIssueCallback, HotkeySubscription,
    InputBackend, PasteShortcut, is_reserved_system_hotkey, parse_hotkey_spec,
};

pub const PORTAL_SHORTCUT_ID_TOGGLE: &str = "toggle_panel";
pub const PORTAL_SHORTCUT_ID_COMPACT: &str = "toggle_compact";
pub const PORTAL_SHORTCUT_ID_PAUSE: &str = "toggle_pause";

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

/// Sanitizes a D-Bus unique connection name (e.g. `":1.142"`) into the XDG Portal sender token
/// format (`"1_142"`).
pub fn sanitize_dbus_sender_token(unique_name: &str) -> String {
    unique_name
        .trim_start_matches(':')
        .chars()
        .map(|ch| if ch == '.' { '_' } else { ch })
        .collect()
}

/// Converts a ClipboardX shortcut specification (e.g. `"Alt+V"`, `"Ctrl+\\"`, `"Win+Shift+V"`)
/// into an XDG Desktop Portal `GlobalShortcuts` `preferred_trigger` string (e.g. `"ALT+v"`,
/// `"CTRL+backslash"`, `"LOGO+SHIFT+v"`).
pub fn to_xdg_portal_preferred_trigger(spec: &str) -> Option<String> {
    if is_reserved_system_hotkey(spec) {
        return None;
    }
    let parsed = parse_hotkey_spec(spec)?;
    let key_sym = portal_keysym_name(parsed.key)?;
    let mut parts = Vec::with_capacity(5);
    if parsed.modifiers.meta {
        parts.push("LOGO");
    }
    if parsed.modifiers.ctrl {
        parts.push("CTRL");
    }
    if parsed.modifiers.alt {
        parts.push("ALT");
    }
    if parsed.modifiers.shift {
        parts.push("SHIFT");
    }
    if parts.is_empty() {
        return None;
    }
    parts.push(key_sym);
    Some(parts.join("+"))
}

const fn portal_keysym_name(key: CanonicalKey) -> Option<&'static str> {
    match key {
        CanonicalKey::KeyA => Some("a"),
        CanonicalKey::KeyB => Some("b"),
        CanonicalKey::KeyC => Some("c"),
        CanonicalKey::KeyD => Some("d"),
        CanonicalKey::KeyE => Some("e"),
        CanonicalKey::KeyF => Some("f"),
        CanonicalKey::KeyG => Some("g"),
        CanonicalKey::KeyH => Some("h"),
        CanonicalKey::KeyI => Some("i"),
        CanonicalKey::KeyJ => Some("j"),
        CanonicalKey::KeyK => Some("k"),
        CanonicalKey::KeyL => Some("l"),
        CanonicalKey::KeyM => Some("m"),
        CanonicalKey::KeyN => Some("n"),
        CanonicalKey::KeyO => Some("o"),
        CanonicalKey::KeyP => Some("p"),
        CanonicalKey::KeyQ => Some("q"),
        CanonicalKey::KeyR => Some("r"),
        CanonicalKey::KeyS => Some("s"),
        CanonicalKey::KeyT => Some("t"),
        CanonicalKey::KeyU => Some("u"),
        CanonicalKey::KeyV => Some("v"),
        CanonicalKey::KeyW => Some("w"),
        CanonicalKey::KeyX => Some("x"),
        CanonicalKey::KeyY => Some("y"),
        CanonicalKey::KeyZ => Some("z"),
        CanonicalKey::Digit0 => Some("0"),
        CanonicalKey::Digit1 => Some("1"),
        CanonicalKey::Digit2 => Some("2"),
        CanonicalKey::Digit3 => Some("3"),
        CanonicalKey::Digit4 => Some("4"),
        CanonicalKey::Digit5 => Some("5"),
        CanonicalKey::Digit6 => Some("6"),
        CanonicalKey::Digit7 => Some("7"),
        CanonicalKey::Digit8 => Some("8"),
        CanonicalKey::Digit9 => Some("9"),
        CanonicalKey::F1 => Some("F1"),
        CanonicalKey::F2 => Some("F2"),
        CanonicalKey::F3 => Some("F3"),
        CanonicalKey::F4 => Some("F4"),
        CanonicalKey::F5 => Some("F5"),
        CanonicalKey::F6 => Some("F6"),
        CanonicalKey::F7 => Some("F7"),
        CanonicalKey::F8 => Some("F8"),
        CanonicalKey::F9 => Some("F9"),
        CanonicalKey::F10 => Some("F10"),
        CanonicalKey::F11 => Some("F11"),
        CanonicalKey::F12 => Some("F12"),
        CanonicalKey::Space => Some("space"),
        CanonicalKey::Tab => Some("Tab"),
        CanonicalKey::Enter => Some("Return"),
        CanonicalKey::Backspace => Some("BackSpace"),
        CanonicalKey::Escape => None,
        CanonicalKey::Insert => Some("Insert"),
        CanonicalKey::Delete => Some("Delete"),
        CanonicalKey::Home => Some("Home"),
        CanonicalKey::End => Some("End"),
        CanonicalKey::PageUp => Some("Prior"),
        CanonicalKey::PageDown => Some("Next"),
        CanonicalKey::ArrowUp => Some("Up"),
        CanonicalKey::ArrowDown => Some("Down"),
        CanonicalKey::ArrowLeft => Some("Left"),
        CanonicalKey::ArrowRight => Some("Right"),
        CanonicalKey::Backslash => Some("backslash"),
        CanonicalKey::Backquote => Some("grave"),
        CanonicalKey::Minus => Some("minus"),
        CanonicalKey::Equal => Some("equal"),
        CanonicalKey::BracketLeft => Some("bracketleft"),
        CanonicalKey::BracketRight => Some("bracketright"),
        CanonicalKey::Semicolon => Some("semicolon"),
        CanonicalKey::Quote => Some("apostrophe"),
        CanonicalKey::Comma => Some("comma"),
        CanonicalKey::Period => Some("period"),
        CanonicalKey::Slash => Some("slash"),
    }
}

/// Maps XDG Portal `Activated` / `Deactivated` shortcut identifiers to [`HotkeyEventKind`].
pub fn map_portal_shortcut_signal(shortcut_id: &str, activated: bool) -> Option<HotkeyEventKind> {
    match (shortcut_id, activated) {
        (PORTAL_SHORTCUT_ID_TOGGLE, true) => Some(HotkeyEventKind::TogglePanelPressed),
        (PORTAL_SHORTCUT_ID_TOGGLE, false) => Some(HotkeyEventKind::TogglePanelReleased),
        (PORTAL_SHORTCUT_ID_COMPACT, true) => Some(HotkeyEventKind::ToggleCompactPressed),
        (PORTAL_SHORTCUT_ID_PAUSE, true) => Some(HotkeyEventKind::TogglePausePressed),
        _ => None,
    }
}

/// Evaluates a Portal `BindShortcuts` response (`response_code`, `bound_ids`) against the 3
/// requested shortcut slots, surfacing user cancellation (`response_code == 1`), primary toggle
/// failure, or partial secondary slot omissions as structured [`HotkeyRegistrationIssue`] items.
pub fn evaluate_portal_bound_shortcuts(
    requested: &[(&str, HotkeyEventKind, &str)],
    bound_ids: &[&str],
    response_code: u32,
) -> Result<Vec<HotkeyRegistrationIssue>, (Option<HotkeyEventKind>, String, String)> {
    let primary_shortcut = requested
        .first()
        .map(|(_, _, spec)| (*spec).to_owned())
        .unwrap_or_default();
    if response_code == 1 {
        return Err((
            Some(HotkeyEventKind::TogglePanelPressed),
            primary_shortcut,
            "Wayland GlobalShortcuts portal prompt was cancelled by the user".to_owned(),
        ));
    }
    if response_code != 0 {
        return Err((
            Some(HotkeyEventKind::TogglePanelPressed),
            primary_shortcut,
            format!(
                "Wayland GlobalShortcuts portal rejected shortcut binding (code {response_code})"
            ),
        ));
    }

    let mut partial_issues = Vec::new();
    for &(id, slot, spec) in requested {
        let is_bound = bound_ids.contains(&id);
        if !is_bound {
            if id == PORTAL_SHORTCUT_ID_TOGGLE {
                return Err((
                    Some(slot),
                    spec.to_owned(),
                    format!("primary toggle shortcut '{spec}' was not bound by the desktop portal"),
                ));
            }
            partial_issues.push(HotkeyRegistrationIssue {
                slot: Some(slot),
                shortcut: spec.to_owned(),
                reason: format!(
                    "secondary shortcut '{spec}' was left unbound or conflicted in the desktop portal"
                ),
            });
        }
    }
    Ok(partial_issues)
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
            match portal::try_register_portal_hotkeys(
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
        // Reserved system shortcuts (`Win+L`, `Ctrl+Alt+Delete`) and bare keys are rejected.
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

        // Partial binding: primary toggle succeeds while pause slot was omitted by compositor/user.
        let partial =
            evaluate_portal_bound_shortcuts(&requested, &["toggle_panel", "toggle_compact"], 0);
        assert!(partial.is_ok());
        if let Ok(issues) = partial {
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].slot, Some(HotkeyEventKind::TogglePausePressed));
            assert_eq!(issues[0].shortcut, "Ctrl+Alt+P");
        }

        // User cancellation (`code == 1`) fails closed with an explicit cancellation reason.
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
