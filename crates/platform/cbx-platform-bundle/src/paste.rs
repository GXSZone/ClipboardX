//! Cross-platform focus restoration, pre-paste target verification, Secure Event Input guard,
//! modifier-release synchronization, and terminal-aware paste shortcut dispatch.

use std::thread;
use std::time::{Duration, Instant};

use cbx_model::{ForegroundWindowToken, OsKind, PlatformCapabilities, PlatformError};
use cbx_plat_input::{InputAndHotkeyBackend, PasteShortcut};
use cbx_plat_window_focus::WindowFocusBackend;

const FOCUS_VERIFY_MAX_WAIT: Duration = Duration::from_millis(180);
const FOCUS_VERIFY_POLL_INTERVAL: Duration = Duration::from_millis(15);
const FOCUS_SETTLE_DELAY: Duration = Duration::from_millis(25);
const SECURE_INPUT_GRACE_WAIT: Duration = Duration::from_millis(60);
const SECURE_INPUT_POLL_INTERVAL: Duration = Duration::from_millis(10);
const MODIFIER_RELEASE_MAX_WAIT: Duration = Duration::from_millis(220);
const MODIFIER_RELEASE_POLL_INTERVAL: Duration = Duration::from_millis(8);

/// Timing budgets governing foreground activation verification, transient Secure Input grace,
/// and modifier release waits.
#[derive(Debug, Clone, Copy)]
pub struct PasteTiming {
    pub focus_max_wait: Duration,
    pub focus_poll_interval: Duration,
    pub focus_settle_delay: Duration,
    pub secure_input_grace_wait: Duration,
    pub secure_input_poll_interval: Duration,
    pub modifier_max_wait: Duration,
    pub modifier_poll_interval: Duration,
}

impl Default for PasteTiming {
    fn default() -> Self {
        Self {
            focus_max_wait: FOCUS_VERIFY_MAX_WAIT,
            focus_poll_interval: FOCUS_VERIFY_POLL_INTERVAL,
            focus_settle_delay: FOCUS_SETTLE_DELAY,
            secure_input_grace_wait: SECURE_INPUT_GRACE_WAIT,
            secure_input_poll_interval: SECURE_INPUT_POLL_INTERVAL,
            modifier_max_wait: MODIFIER_RELEASE_MAX_WAIT,
            modifier_poll_interval: MODIFIER_RELEASE_POLL_INTERVAL,
        }
    }
}

fn wait_for_secure_input_clear(
    input: &dyn InputAndHotkeyBackend,
    max_wait: Duration,
    poll_interval: Duration,
) -> bool {
    if !input.is_secure_event_input_enabled() {
        return true;
    }
    let deadline = Instant::now() + max_wait;
    while Instant::now() < deadline {
        if !poll_interval.is_zero() {
            thread::sleep(poll_interval);
        }
        if !input.is_secure_event_input_enabled() {
            return true;
        }
    }
    false
}

/// Selects the appropriate paste chord for the foreground application on `os`.
pub fn preferred_paste_shortcut_for_app(os: OsKind, app_name: &str) -> PasteShortcut {
    if os == OsKind::MacOs {
        return PasteShortcut::Standard;
    }
    let normalized = app_name
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_owned();
    let is_ctrl_shift_v_terminal = matches!(
        normalized.as_str(),
        "alacritty"
            | "wezterm"
            | "wezterm-gui"
            | "kitty"
            | "foot"
            | "ghostty"
            | "gnome-terminal"
            | "gnome-terminal-server"
            | "kgx"
            | "konsole"
            | "xfce4-terminal"
            | "tilix"
            | "terminator"
            | "urxvt"
            | "xterm"
    );
    if is_ctrl_shift_v_terminal {
        PasteShortcut::CtrlShiftV
    } else {
        PasteShortcut::Standard
    }
}

fn auto_paste_unavailable_error(caps: &PlatformCapabilities) -> PlatformError {
    if caps.is_restricted_wayland() {
        PlatformError::Unsupported("Wayland session blocks synthetic input".to_owned())
    } else if caps.requires_accessibility_permission() || !caps.accessibility_granted {
        PlatformError::AccessibilityPermissionDenied
    } else {
        PlatformError::Unsupported("synthetic input unavailable in current session".to_owned())
    }
}

/// Restores focus to `target`, then runs Stage-2 verification and paste dispatch.
pub fn restore_and_paste_with_timing(
    caps: &PlatformCapabilities,
    window_focus: &dyn WindowFocusBackend,
    input: &dyn InputAndHotkeyBackend,
    target: ForegroundWindowToken,
    timing: PasteTiming,
) -> Result<(), PlatformError> {
    if !input.is_accessibility_trusted() {
        return Err(PlatformError::AccessibilityPermissionDenied);
    }
    if !caps.auto_paste {
        return Err(auto_paste_unavailable_error(caps));
    }
    window_focus.restore_foreground_window(target)?;
    verify_and_paste_with_timing(caps, window_focus, input, target, timing)
}

/// Stage-2 paste pipeline executed after the UI thread has hidden the panel and restored focus
/// to `target`: verifies activation, waits briefly for transient Secure Event Input release,
/// waits for held modifiers to release, re-verifies foreground ownership, and dispatches paste.
pub fn verify_and_paste_with_timing(
    caps: &PlatformCapabilities,
    window_focus: &dyn WindowFocusBackend,
    input: &dyn InputAndHotkeyBackend,
    target: ForegroundWindowToken,
    timing: PasteTiming,
) -> Result<(), PlatformError> {
    if !input.is_accessibility_trusted() {
        return Err(PlatformError::AccessibilityPermissionDenied);
    }
    if !caps.auto_paste {
        return Err(auto_paste_unavailable_error(caps));
    }

    if caps.foreground_window_capture {
        let deadline = Instant::now() + timing.focus_max_wait;
        let mut active = window_focus.is_foreground_window(target);
        while !active && Instant::now() < deadline {
            if !timing.focus_poll_interval.is_zero() {
                thread::sleep(timing.focus_poll_interval);
            }
            active = window_focus.is_foreground_window(target);
        }
        if !active {
            return Err(PlatformError::Window(
                "target foreground window did not become active".to_owned(),
            ));
        }

        if !timing.focus_settle_delay.is_zero() {
            thread::sleep(timing.focus_settle_delay);
        }

        if !window_focus.is_foreground_window(target) {
            return Err(PlatformError::Window(
                "target foreground window changed before paste".to_owned(),
            ));
        }
    } else if !timing.focus_settle_delay.is_zero() {
        thread::sleep(timing.focus_settle_delay);
    }

    if window_focus.is_foreground_target_elevated(target) {
        return Err(PlatformError::ElevatedTargetBlocked);
    }

    if !wait_for_secure_input_clear(
        input,
        timing.secure_input_grace_wait,
        timing.secure_input_poll_interval,
    ) {
        return Err(PlatformError::SecureInputBlocked);
    }

    let mod_deadline = Instant::now() + timing.modifier_max_wait;
    while input.are_any_modifiers_held() && Instant::now() < mod_deadline {
        if !timing.modifier_poll_interval.is_zero() {
            thread::sleep(timing.modifier_poll_interval);
        }
    }
    if input.are_any_modifiers_held() {
        return Err(PlatformError::InputSimulation(
            "physical modifier keys remained held before paste".to_owned(),
        ));
    }

    if caps.foreground_window_capture && !window_focus.is_foreground_window(target) {
        return Err(PlatformError::Window(
            "target foreground window changed while waiting for modifiers".to_owned(),
        ));
    }

    if input.is_secure_event_input_enabled() {
        return Err(PlatformError::SecureInputBlocked);
    }

    let shortcut = window_focus
        .query_active_window_info()
        .app_name
        .map(|app| preferred_paste_shortcut_for_app(caps.os_kind(), &app))
        .unwrap_or(PasteShortcut::Standard);
    input.simulate_paste(shortcut)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect, SimulatedKey};
    use cbx_plat_input::{HotkeyCallback, HotkeyRegistrationGuard};
    use cbx_plat_window_focus::{
        ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard, WindowRole,
    };

    use super::*;

    struct MockFocus {
        checks: Mutex<VecDeque<bool>>,
        elevated: bool,
        app_name: Option<String>,
        restore_calls: AtomicUsize,
        events: std::sync::Arc<Mutex<Vec<&'static str>>>,
    }

    impl WindowFocusBackend for MockFocus {
        fn query_active_window_info(&self) -> ActiveWindowInfo {
            ActiveWindowInfo {
                app_name: self.app_name.clone(),
                window_title: None,
                process_id: None,
            }
        }
        fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
            None
        }
        fn restore_foreground_window(
            &self,
            _token: ForegroundWindowToken,
        ) -> Result<(), PlatformError> {
            self.restore_calls.fetch_add(1, Ordering::AcqRel);
            if let Ok(mut ev) = self.events.lock() {
                ev.push("restore");
            }
            Ok(())
        }
        fn is_foreground_window(&self, _token: ForegroundWindowToken) -> bool {
            self.checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(false)
        }
        fn is_foreground_target_elevated(&self, _token: ForegroundWindowToken) -> bool {
            self.elevated
        }
        fn is_own_process_foreground(&self) -> bool {
            false
        }
        fn list_running_desktop_apps(&self) -> Vec<String> {
            Vec::new()
        }
        fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect> {
            None
        }
        fn bring_main_to_front(&self, _keep_topmost: bool) {}
        fn register_window_role(&self, _role: WindowRole) -> Option<NativeWindowHandle> {
            None
        }
        fn reset_window_role(&self, _role: WindowRole) {}
        fn configure_tray_popup(&self, _: PhysicalPoint, _: i32, _: i32, _: i32) {}
        fn configure_pin_sticker(&self) {}
        fn position_hover_popup(&self, _placement: HoverPopupPlacement) -> bool {
            true
        }
        fn hide_hover_popup(&self) {}
        fn activate_hover_popup(&self) {}
        fn restore_main_focus_from_hover(&self) {}
        fn is_cursor_over_role(&self, _role: WindowRole) -> Option<bool> {
            None
        }
        fn subscribe_outside_click(&self, _callback: OutsideClickCallback) -> SubscriptionGuard {
            SubscriptionGuard::noop()
        }
    }

    struct MockInput {
        secure_checks: Mutex<VecDeque<bool>>,
        default_secure: bool,
        modifier_checks: Mutex<VecDeque<bool>>,
        paste_shortcuts: Mutex<Vec<PasteShortcut>>,
        events: std::sync::Arc<Mutex<Vec<&'static str>>>,
    }

    impl InputAndHotkeyBackend for MockInput {
        fn is_hotkey_modifier_held(&self, _hotkey_spec: &str) -> bool {
            false
        }
        fn is_hotkey_main_key_held(&self, _hotkey_spec: &str) -> bool {
            false
        }
        fn are_any_modifiers_held(&self) -> bool {
            self.modifier_checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(false)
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
        fn is_secure_event_input_enabled(&self) -> bool {
            if let Ok(mut ev) = self.events.lock() {
                ev.push("secure_check");
            }
            self.secure_checks
                .lock()
                .ok()
                .and_then(|mut q| q.pop_front())
                .unwrap_or(self.default_secure)
        }
        fn simulate_paste(&self, shortcut: PasteShortcut) -> Result<(), PlatformError> {
            if let Ok(mut list) = self.paste_shortcuts.lock() {
                list.push(shortcut);
            }
            if let Ok(mut ev) = self.events.lock() {
                ev.push("paste");
            }
            Ok(())
        }
        fn simulate_key_tap(&self, _key: SimulatedKey) -> Result<(), PlatformError> {
            Ok(())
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

    fn fast_timing() -> PasteTiming {
        PasteTiming {
            focus_max_wait: Duration::from_millis(20),
            focus_poll_interval: Duration::from_millis(1),
            focus_settle_delay: Duration::from_millis(0),
            secure_input_grace_wait: Duration::from_millis(12),
            secure_input_poll_interval: Duration::from_millis(1),
            modifier_max_wait: Duration::from_millis(20),
            modifier_poll_interval: Duration::from_millis(1),
        }
    }

    #[test]
    fn restores_focus_before_checking_secure_event_input() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let focus = MockFocus {
            checks: Mutex::new([true, true, true].into_iter().collect()),
            elevated: false,
            app_name: Some("Notes".to_owned()),
            restore_calls: AtomicUsize::new(0),
            events: std::sync::Arc::clone(&events),
        };
        let input = MockInput {
            secure_checks: Mutex::new(VecDeque::new()),
            default_secure: true,
            modifier_checks: Mutex::new(VecDeque::new()),
            paste_shortcuts: Mutex::new(Vec::new()),
            events: std::sync::Arc::clone(&events),
        };

        let res = restore_and_paste_with_timing(
            &PlatformCapabilities::macos_cocoa(true),
            &focus,
            &input,
            ForegroundWindowToken(101),
            fast_timing(),
        );
        assert!(matches!(res, Err(PlatformError::SecureInputBlocked)));
        assert_eq!(focus.restore_calls.load(Ordering::Acquire), 1);
        assert!(
            input
                .paste_shortcuts
                .lock()
                .map(|g| g.is_empty())
                .unwrap_or(false)
        );
        let recorded = events.lock().map(|g| g.clone()).unwrap_or_default();
        assert_eq!(recorded.first().copied(), Some("restore"));
        assert!(recorded.len() >= 2 && recorded[1..].iter().all(|&e| e == "secure_check"));
    }

    #[test]
    fn stage2_verify_and_paste_succeeds_when_transient_secure_input_clears_within_grace() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let focus = MockFocus {
            checks: Mutex::new([true, true, true].into_iter().collect()),
            elevated: false,
            app_name: Some("Notes".to_owned()),
            restore_calls: AtomicUsize::new(0),
            events: std::sync::Arc::clone(&events),
        };
        let input = MockInput {
            secure_checks: Mutex::new([true, true, false, false].into_iter().collect()),
            default_secure: false,
            modifier_checks: Mutex::new(VecDeque::new()),
            paste_shortcuts: Mutex::new(Vec::new()),
            events: std::sync::Arc::clone(&events),
        };

        let res = verify_and_paste_with_timing(
            &PlatformCapabilities::macos_cocoa(true),
            &focus,
            &input,
            ForegroundWindowToken(102),
            fast_timing(),
        );
        assert!(res.is_ok());
        assert_eq!(focus.restore_calls.load(Ordering::Acquire), 0);
        assert_eq!(
            input
                .paste_shortcuts
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            vec![PasteShortcut::Standard]
        );
    }

    #[test]
    fn aborts_paste_when_foreground_switches_during_modifier_release_wait() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let focus = MockFocus {
            checks: Mutex::new([true, true, false].into_iter().collect()),
            elevated: false,
            app_name: Some("Terminal".to_owned()),
            restore_calls: AtomicUsize::new(0),
            events: std::sync::Arc::clone(&events),
        };
        let input = MockInput {
            secure_checks: Mutex::new([false, false].into_iter().collect()),
            default_secure: false,
            modifier_checks: Mutex::new([true, true, false].into_iter().collect()),
            paste_shortcuts: Mutex::new(Vec::new()),
            events: std::sync::Arc::clone(&events),
        };

        let res = restore_and_paste_with_timing(
            &PlatformCapabilities::macos_cocoa(true),
            &focus,
            &input,
            ForegroundWindowToken(202),
            fast_timing(),
        );
        assert!(matches!(res, Err(PlatformError::Window(_))));
        assert_eq!(focus.restore_calls.load(Ordering::Acquire), 1);
        assert!(
            input
                .paste_shortcuts
                .lock()
                .map(|g| g.is_empty())
                .unwrap_or(false)
        );
    }

    #[test]
    fn dispatches_terminal_and_standard_paste_after_all_verifications_pass() {
        let events = std::sync::Arc::new(Mutex::new(Vec::new()));
        let focus = MockFocus {
            checks: Mutex::new([false, true, true, true].into_iter().collect()),
            elevated: false,
            app_name: Some("Alacritty".to_owned()),
            restore_calls: AtomicUsize::new(0),
            events: std::sync::Arc::clone(&events),
        };
        let input = MockInput {
            secure_checks: Mutex::new([false, false].into_iter().collect()),
            default_secure: false,
            modifier_checks: Mutex::new([true, false].into_iter().collect()),
            paste_shortcuts: Mutex::new(Vec::new()),
            events: std::sync::Arc::clone(&events),
        };

        let res = restore_and_paste_with_timing(
            &PlatformCapabilities::linux_x11(),
            &focus,
            &input,
            ForegroundWindowToken(303),
            fast_timing(),
        );
        assert!(res.is_ok());
        assert_eq!(
            input
                .paste_shortcuts
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            vec![PasteShortcut::CtrlShiftV]
        );
        assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::MacOs, "kitty"),
            PasteShortcut::Standard
        );
    }
}
