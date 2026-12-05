use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, OsKind, PhysicalPoint, PhysicalRect,
    PlatformCapabilities, PlatformError, SimulatedKey,
};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};
use cbx_platform_bundle::{
    PasteTiming, preferred_paste_shortcut_for_app, verify_and_paste_with_timing,
};
use proptest::prelude::*;

struct PropFocus {
    is_fg: bool,
    elevated: bool,
    app_name: String,
}

impl WindowFocusBackend for PropFocus {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo {
            app_name: Some(self.app_name.clone()),
            window_title: None,
            process_id: Some(123),
        }
    }
    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        Some(ForegroundWindowToken(1))
    }
    fn restore_foreground_window(&self, _: ForegroundWindowToken) -> Result<(), PlatformError> {
        Ok(())
    }
    fn is_foreground_window(&self, _: ForegroundWindowToken) -> bool {
        self.is_fg
    }
    fn is_foreground_target_elevated(&self, _: ForegroundWindowToken) -> bool {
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
    fn bring_main_to_front(&self, _: bool) {}
    fn register_window_role(&self, _: WindowRole) -> Option<NativeWindowHandle> {
        None
    }
    fn reset_window_role(&self, _: WindowRole) {}
    fn configure_tray_popup(&self, _: PhysicalPoint, _: i32, _: i32, _: i32) {}
    fn configure_pin_sticker(&self) {}
    fn position_hover_popup(&self, _: HoverPopupPlacement) -> bool {
        true
    }
    fn hide_hover_popup(&self) {}
    fn activate_hover_popup(&self) {}
    fn restore_main_focus_from_hover(&self) {}
    fn is_cursor_over_role(&self, _: WindowRole) -> Option<bool> {
        None
    }
    fn subscribe_outside_click(&self, _: OutsideClickCallback) -> SubscriptionGuard {
        SubscriptionGuard::noop()
    }
}

struct PropInput {
    trusted: bool,
    secure: bool,
    mods_held: bool,
    paste_calls: AtomicUsize,
}

impl InputAndHotkeyBackend for PropInput {
    fn is_hotkey_modifier_held(&self, _: &str) -> bool {
        false
    }
    fn is_hotkey_main_key_held(&self, _: &str) -> bool {
        false
    }
    fn are_any_modifiers_held(&self) -> bool {
        self.mods_held
    }
    fn is_left_mouse_button_down(&self) -> bool {
        false
    }
    fn is_any_mouse_button_down(&self) -> bool {
        false
    }
    fn is_accessibility_trusted(&self) -> bool {
        self.trusted
    }
    fn is_secure_event_input_enabled(&self) -> bool {
        self.secure
    }
    fn simulate_paste(&self, _: PasteShortcut) -> Result<(), PlatformError> {
        self.paste_calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
    fn simulate_key_tap(&self, _: SimulatedKey) -> Result<(), PlatformError> {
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Issue #11 + INV-12 + P1-2: `verify_and_paste_with_timing` dispatches `simulate_paste`
    /// EXACTLY once iff real-time accessibility trust, auto_paste capability, foreground match,
    /// non-elevated target, non-secure-input, and released modifiers ALL hold simultaneously.
    #[test]
    fn paste_safety_gates_never_fire_when_any_precondition_fails(
        auto_paste in any::<bool>(),
        stale_cap_trust in any::<bool>(),
        live_trust in any::<bool>(),
        is_fg in any::<bool>(),
        elevated in any::<bool>(),
        secure in any::<bool>(),
        mods_held in any::<bool>(),
    ) {
        let mut caps = PlatformCapabilities::macos_cocoa(stale_cap_trust);
        caps.auto_paste = auto_paste;

        let focus = PropFocus {
            is_fg,
            elevated,
            app_name: "Code".to_owned(),
        };
        let input = PropInput {
            trusted: live_trust,
            secure,
            mods_held,
            paste_calls: AtomicUsize::new(0),
        };
        let timing = PasteTiming {
            focus_max_wait: Duration::ZERO,
            focus_poll_interval: Duration::ZERO,
            focus_settle_delay: Duration::ZERO,
            secure_input_grace_wait: Duration::ZERO,
            secure_input_poll_interval: Duration::ZERO,
            modifier_max_wait: Duration::ZERO,
            modifier_poll_interval: Duration::ZERO,
        };

        let res = verify_and_paste_with_timing(
            &caps,
            &focus,
            &input,
            ForegroundWindowToken(42),
            timing,
        );
        let should_succeed =
            live_trust && auto_paste && is_fg && !elevated && !secure && !mods_held;
        prop_assert_eq!(res.is_ok(), should_succeed);
        prop_assert_eq!(
            input.paste_calls.load(Ordering::Relaxed),
            usize::from(should_succeed)
        );
    }

    /// Terminal shortcut routing: macOS always uses Standard (`Cmd+V`), while non-macOS
    /// terminals use `Ctrl+Shift+V` regardless of casing or `.exe` suffix.
    #[test]
    fn terminal_shortcut_routing_respects_os_and_case(
        term in prop_oneof![
            Just("alacritty"),
            Just("kitty"),
            Just("wezterm"),
            Just("gnome-terminal"),
            Just("konsole"),
        ],
        upper in any::<bool>(),
        with_exe in any::<bool>(),
    ) {
        let mut app = if upper { term.to_ascii_uppercase() } else { term.to_owned() };
        if with_exe {
            app.push_str(".exe");
        }
        prop_assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::MacOs, &app),
            PasteShortcut::Standard
        );
        prop_assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::Linux, &app),
            PasteShortcut::CtrlShiftV
        );
        prop_assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::Windows, &app),
            PasteShortcut::CtrlShiftV
        );
    }
}
