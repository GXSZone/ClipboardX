//! Pure-safe Linux native Wayland [`InputBackend`] and [`DragBackend`] implementations.
//!
//! Integrates cancellable D-Bus XDG Desktop Portal `org.freedesktop.portal.GlobalShortcuts`
//! sessions for Wayland global hotkeys and `org.freedesktop.portal.RemoteDesktop` (`ConnectToEIS` +
//! `0o600` `restore_token`) pure-safe `EIS` keyboard injection for Wayland auto-paste, degrading
//! cleanly with structured [`PlatformError::Unsupported`] diagnostics when unavailable.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cbx_model::{HotkeyEventKind, MouseTriggerButton, PlatformError, SimulatedKey};
use cbx_platform_shared::{
    DragBackend, HotkeyRegistrationIssue, HotkeyRegistrationIssueCallback, HotkeySubscription,
    InputBackend, NativeDragBadgeVisual, NativeDragData, NativeDragOutcome, PasteShortcut,
    parse_hotkey,
};

pub use crate::ffi::eis::{
    EIS_HEADER_BYTES, EVDEV_KEY_ENTER, EVDEV_KEY_LEFTCTRL, EVDEV_KEY_LEFTSHIFT, EVDEV_KEY_TAB,
    EVDEV_KEY_V, EisFrame, EisKeyStep, EisKeyboardSession, eis_key_tap_steps, eis_paste_steps,
    encode_eis_frame, read_eis_frame,
};
pub use crate::ffi::portal::{
    PORTAL_SHORTCUT_ID_COMPACT, PORTAL_SHORTCUT_ID_PAUSE, PORTAL_SHORTCUT_ID_QUEUE,
    PORTAL_SHORTCUT_ID_TOGGLE, default_portal_restore_token_path, evaluate_portal_bound_shortcuts,
    is_private_portal_token_mode, map_portal_shortcut_signal, read_portal_restore_token_at,
    resolve_portal_restore_token_path_from_env, sanitize_dbus_sender_token,
    to_xdg_portal_preferred_trigger, write_portal_restore_token_at,
};

const WAYLAND_HOTKEY_LIMITATION_REASON: &str = "Wayland compositor lacks GlobalShortcuts portal support; bind `clipboardx --toggle` in your desktop shortcut settings";

/// Isolated pure-safe Linux native Wayland input and XDG Portal hotkey/EIS backend.
#[derive(Debug, Clone)]
pub struct LinuxWaylandInputBackend {
    toggle_held: Arc<AtomicBool>,
    portal_enabled: bool,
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
            portal_enabled: true,
        }
    }

    /// Constructs a Wayland input backend with live D-Bus Portal calls disabled (used in
    /// deterministic headless unit tests so host desktop authorization dialogs never pop up).
    pub fn without_portal() -> Self {
        Self {
            toggle_held: Arc::new(AtomicBool::new(false)),
            portal_enabled: false,
        }
    }

    /// Returns whether live XDG Desktop Portal D-Bus integration is enabled for this instance.
    pub const fn is_portal_enabled(&self) -> bool {
        self.portal_enabled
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
    queue_spec: Option<&'a str>,
    required_slot: Option<HotkeyEventKind>,
) -> &'a str {
    match required_slot {
        Some(HotkeyEventKind::TogglePanelPressed | HotkeyEventKind::TogglePanelReleased) | None => {
            toggle_spec
        }
        Some(HotkeyEventKind::ToggleCompactPressed) => compact_spec,
        Some(HotkeyEventKind::TogglePausePressed) => pause_spec,
        Some(HotkeyEventKind::AdvancePasteQueuePressed) => queue_spec
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(toggle_spec),
    }
}

fn shortcuts_conflict(lhs: &str, rhs: &str) -> bool {
    if lhs.trim().eq_ignore_ascii_case(rhs.trim()) {
        return true;
    }
    match (parse_hotkey(lhs), parse_hotkey(rhs)) {
        (Ok(a), Ok(b)) => a.id() == b.id(),
        _ => false,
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

    fn is_mouse_trigger_button_down(&self, _button: MouseTriggerButton) -> bool {
        false
    }

    fn is_accessibility_trusted(&self) -> bool {
        true
    }

    fn send_native_paste_with_shortcut(
        &self,
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        #[cfg(target_os = "linux")]
        if self.portal_enabled {
            let steps = crate::ffi::eis::eis_paste_steps(shortcut);
            return Some(crate::ffi::portal::send_wayland_portal_eis_steps(&steps));
        }
        let _ = shortcut;
        Some(Err(PlatformError::Unsupported(
            "Wayland compositor blocks unauthorized global synthetic paste".to_owned(),
        )))
    }

    fn send_native_key_tap(&self, key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        #[cfg(target_os = "linux")]
        if self.portal_enabled {
            let steps = crate::ffi::eis::eis_key_tap_steps(key);
            return Some(crate::ffi::portal::send_wayland_portal_eis_steps(&steps));
        }
        let _ = key;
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
        self.register_hotkeys_with_queue(
            toggle_spec,
            compact_spec,
            pause_spec,
            None,
            required_slot,
            on_issue,
        )
    }

    fn register_hotkeys_with_queue(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        queue_spec: Option<&str>,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        let queue_trimmed = queue_spec.map(str::trim).filter(|s| !s.is_empty());
        let mut active_specs = vec![toggle_spec, compact_spec, pause_spec];
        if let Some(q) = queue_trimmed {
            active_specs.push(q);
        }
        for i in 0..active_specs.len() {
            for j in (i + 1)..active_specs.len() {
                if shortcuts_conflict(active_specs[i], active_specs[j]) {
                    return Err(PlatformError::Hotkey(
                        "duplicate shortcut assigned to multiple actions".to_owned(),
                    ));
                }
            }
        }

        #[cfg(target_os = "linux")]
        if self.portal_enabled {
            match crate::ffi::portal::try_register_portal_hotkeys_with_queue(
                toggle_spec,
                compact_spec,
                pause_spec,
                queue_trimmed,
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

        let shortcut = shortcut_for_requested_slot(
            toggle_spec,
            compact_spec,
            pause_spec,
            queue_trimmed,
            required_slot,
        );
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

    fn start_native_drag_with_badge(
        &self,
        _data: &NativeDragData,
        _badge: Option<&NativeDragBadgeVisual>,
    ) -> NativeDragOutcome {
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
        assert_eq!(PORTAL_SHORTCUT_ID_QUEUE, "clipboardx-queue-advance");
        assert_eq!(
            map_portal_shortcut_signal(PORTAL_SHORTCUT_ID_QUEUE, true),
            Some(HotkeyEventKind::AdvancePasteQueuePressed)
        );
        assert_eq!(
            map_portal_shortcut_signal(PORTAL_SHORTCUT_ID_QUEUE, false),
            None
        );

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
            (
                PORTAL_SHORTCUT_ID_QUEUE,
                HotkeyEventKind::AdvancePasteQueuePressed,
                "Ctrl+Shift+G",
            ),
        ];

        let partial =
            evaluate_portal_bound_shortcuts(&requested, &["toggle_panel", "toggle_compact"], 0);
        assert!(partial.is_ok());
        if let Ok(issues) = partial {
            assert_eq!(issues.len(), 2);
            assert_eq!(issues[0].slot, Some(HotkeyEventKind::TogglePausePressed));
            assert_eq!(issues[0].shortcut, "Ctrl+Alt+P");
            assert_eq!(
                issues[1].slot,
                Some(HotkeyEventKind::AdvancePasteQueuePressed)
            );
            assert_eq!(issues[1].shortcut, "Ctrl+Shift+G");
        }

        let cancelled = evaluate_portal_bound_shortcuts(&requested, &["toggle_panel"], 1);
        assert!(cancelled.is_err());
    }

    #[test]
    fn wayland_input_and_drag_degrade_cleanly_when_portal_is_absent() {
        let input = LinuxWaylandInputBackend::without_portal();
        assert!(!input.is_hotkey_modifier_held("Alt+V"));
        assert!(!input.is_hotkey_main_key_held("Alt+V"));
        assert!(!input.are_any_modifiers_held());
        assert!(!input.is_left_mouse_button_down());
        assert!(!input.is_any_mouse_button_down());
        assert!(!input.is_mouse_trigger_button_down(MouseTriggerButton::MiddleClickHold));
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

        let dup_queue = input.register_hotkeys_with_queue(
            "Alt+V",
            "Ctrl+\\",
            "Ctrl+Alt+P",
            Some("alt+v"),
            Some(HotkeyEventKind::AdvancePasteQueuePressed),
            Arc::new(|_| {}),
        );
        assert!(matches!(dup_queue, Err(PlatformError::Hotkey(_))));

        let queue_issues = Arc::new(Mutex::new(Vec::new()));
        let queue_sink = Arc::clone(&queue_issues);
        let queue_res = input.register_hotkeys_with_queue(
            "Alt+V",
            "Ctrl+\\",
            "Ctrl+Alt+P",
            Some("Ctrl+Shift+G"),
            Some(HotkeyEventKind::AdvancePasteQueuePressed),
            Arc::new(move |issue| {
                if let Ok(mut g) = queue_sink.lock() {
                    g.push(issue);
                }
            }),
        );
        assert!(matches!(queue_res, Err(PlatformError::Unsupported(_))));
        let q_rec = queue_issues.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(q_rec.len(), 1);
        assert_eq!(
            q_rec[0].slot,
            Some(HotkeyEventKind::AdvancePasteQueuePressed)
        );
        assert_eq!(q_rec[0].shortcut, "Ctrl+Shift+G");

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

    #[test]
    fn portal_restore_token_storage_enforces_xdg_paths_and_strict_0600_mode() -> std::io::Result<()>
    {
        use std::time::{SystemTime, UNIX_EPOCH};

        assert_eq!(
            resolve_portal_restore_token_path_from_env(Some("/var/xdg-data"), Some("/home/alice")),
            Some(
                PathBuf::from("/var/xdg-data")
                    .join("clipboardx")
                    .join("portal_remote_desktop.token")
            )
        );
        assert_eq!(
            resolve_portal_restore_token_path_from_env(Some("  "), Some("/home/alice")),
            Some(
                PathBuf::from("/home/alice")
                    .join(".local")
                    .join("share")
                    .join("clipboardx")
                    .join("portal_remote_desktop.token")
            )
        );
        assert_eq!(resolve_portal_restore_token_path_from_env(None, None), None);

        assert!(is_private_portal_token_mode(0o600));
        assert!(is_private_portal_token_mode(0o400));
        assert!(!is_private_portal_token_mode(0o644));
        assert!(!is_private_portal_token_mode(0o660));

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "cbx-portal-token-test-{}-{nanos}",
            std::process::id()
        ));
        let token_path = dir.join("clipboardx").join("portal_remote_desktop.token");

        write_portal_restore_token_at(&token_path, "  tok-uuid-9876  ")?;
        assert_eq!(
            read_portal_restore_token_at(&token_path),
            Some("tok-uuid-9876".to_owned())
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o644))?;
            assert_eq!(read_portal_restore_token_at(&token_path), None);
        }

        write_portal_restore_token_at(&token_path, "")?;
        assert!(!token_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
