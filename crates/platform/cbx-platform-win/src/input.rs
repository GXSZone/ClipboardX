//! Windows physical key/mouse polling, atomic `SendInput` paste/key synthesis, table-driven
//! `global-hotkey` registration, and single-track `WH_KEYBOARD_LL` pre-arm & passive key routing.

use cbx_model::{HotkeyEventKind, MouseTriggerButton, PlatformError, SimulatedKey};
#[cfg(target_os = "windows")]
use cbx_model::{NativeWindowHandle, PassivePanelKeyEvent};
#[cfg(target_os = "windows")]
use cbx_platform_shared::PassiveOverlayWakeupCallback;
use cbx_platform_shared::{
    GlobalHotkeySlots, HotkeyCaptureSubscription, HotkeyRegistrationIssueCallback,
    HotkeySubscription, InputBackend, PasteShortcut,
};

/// Cross-channel deduplication window (milliseconds) guarding against simultaneous `WH_KEYBOARD_LL`
/// and `WM_HOTKEY` delivery of `TogglePanelPressed` on exotic keyboard drivers while still allowing
/// rapid intentional human double-taps (`>= 45ms`).
pub const DUAL_CHANNEL_TOGGLE_DEDUP_MS: u64 = 45;

/// Returns `true` when a `TogglePanelPressed` event should be dropped as an immediate cross-channel
/// duplicate of a toggle emitted on the complementary input channel (`WH_KEYBOARD_LL` vs `WM_HOTKEY`).
pub const fn should_dedup_dual_channel_toggle(
    last_from_hook: bool,
    last_tick_ms: u64,
    current_from_hook: bool,
    now_tick_ms: u64,
) -> bool {
    last_tick_ms != 0
        && last_from_hook != current_from_hook
        && now_tick_ms.saturating_sub(last_tick_ms) < DUAL_CHANNEL_TOGGLE_DEDUP_MS
}

/// Windows native implementation of [`InputBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinInputBackend;

impl WinInputBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod sim {
    use cbx_model::MouseTriggerButton;
    use cbx_platform_shared::{parse_hotkey_spec, split_hotkey_spec, windows_vk_for_key};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RWIN, VK_SHIFT,
        VK_XBUTTON1, VK_XBUTTON2,
    };

    pub(super) use crate::ffi::kbd_hook::{send_native_key_tap, send_native_paste_chord};
    use crate::ffi::win32_hwnd::is_vk_down;

    pub(super) fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool {
        is_modifier_held_with(hotkey_spec, is_vk_down)
    }

    pub(super) fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool {
        is_main_key_held_with(hotkey_spec, is_vk_down)
    }

    pub(super) fn is_left_mouse_button_down() -> bool {
        is_vk_down(i32::from(VK_LBUTTON.0))
    }

    pub(super) fn is_any_mouse_button_down() -> bool {
        is_vk_down(i32::from(VK_LBUTTON.0))
            || is_vk_down(i32::from(VK_RBUTTON.0))
            || is_vk_down(i32::from(VK_MBUTTON.0))
    }

    const fn mouse_trigger_button_vk(button: MouseTriggerButton) -> Option<i32> {
        match button {
            MouseTriggerButton::Disabled => None,
            MouseTriggerButton::MiddleClickHold => Some(VK_MBUTTON.0 as i32),
            MouseTriggerButton::SideBackHold => Some(VK_XBUTTON1.0 as i32),
            MouseTriggerButton::SideForwardHold => Some(VK_XBUTTON2.0 as i32),
        }
    }

    pub(super) fn is_mouse_trigger_button_down(button: MouseTriggerButton) -> bool {
        mouse_trigger_button_vk(button).is_some_and(is_vk_down)
    }

    pub(super) fn are_any_modifiers_held() -> bool {
        [
            i32::from(VK_MENU.0),
            i32::from(VK_SHIFT.0),
            i32::from(VK_CONTROL.0),
            i32::from(VK_LWIN.0),
            i32::from(VK_RWIN.0),
        ]
        .into_iter()
        .any(is_vk_down)
    }

    fn is_modifier_held_with<F>(hotkey_spec: &str, is_down: F) -> bool
    where
        F: Fn(i32) -> bool,
    {
        let (mods, _) = split_hotkey_spec(hotkey_spec);
        if mods.is_empty() {
            return false;
        }
        if mods.alt && !is_down(i32::from(VK_MENU.0)) {
            return false;
        }
        if mods.ctrl && !is_down(i32::from(VK_CONTROL.0)) {
            return false;
        }
        if mods.shift && !is_down(i32::from(VK_SHIFT.0)) {
            return false;
        }
        if mods.meta && !(is_down(i32::from(VK_LWIN.0)) || is_down(i32::from(VK_RWIN.0))) {
            return false;
        }
        true
    }

    fn parse_main_key_vk(hotkey_spec: &str) -> Option<i32> {
        parse_hotkey_spec(hotkey_spec).map(|parsed| windows_vk_for_key(parsed.key) as i32)
    }

    fn is_main_key_held_with<F>(hotkey_spec: &str, is_down: F) -> bool
    where
        F: Fn(i32) -> bool,
    {
        let Some(vk) = parse_main_key_vk(hotkey_spec) else {
            return false;
        };
        is_down(vk)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const VK_V_I32: i32 = 0x56;

        #[test]
        fn alt_v_physical_hold_tracks_modifier_and_main_key_independently() {
            let both_down = |vk: i32| vk == i32::from(VK_MENU.0) || vk == VK_V_I32;
            let only_v_down = |vk: i32| vk == VK_V_I32;
            let only_alt_down = |vk: i32| vk == i32::from(VK_MENU.0);
            let none_down = |_vk: i32| false;

            assert!(is_modifier_held_with("Alt+V", both_down));
            assert!(is_main_key_held_with("Alt+V", both_down));

            assert!(!is_modifier_held_with("Alt+V", only_v_down));
            assert!(is_main_key_held_with("Alt+V", only_v_down));

            assert!(is_modifier_held_with("Alt+V", only_alt_down));
            assert!(!is_main_key_held_with("Alt+V", only_alt_down));

            assert!(!is_modifier_held_with("Alt+V", none_down));
            assert!(!is_main_key_held_with("Alt+V", none_down));
        }

        #[test]
        fn modifier_and_main_key_detection_covers_win_cmd_meta_and_extended_keys() {
            let rwin_v = |vk: i32| vk == i32::from(VK_RWIN.0) || vk == VK_V_I32;
            assert!(is_modifier_held_with("Win+V", rwin_v));
            assert!(is_modifier_held_with("Cmd+V", rwin_v));
            assert!(is_modifier_held_with("Meta+V", rwin_v));
            assert!(is_main_key_held_with("Win+V", rwin_v));

            assert!(!is_modifier_held_with("F8", |_| true));
            assert_eq!(parse_main_key_vk("Alt+F8"), Some(0x77));
            assert_eq!(parse_main_key_vk("Ctrl+\\"), Some(0xDC));
            assert_eq!(parse_main_key_vk("Alt+Insert"), Some(0x2D));
            assert_eq!(parse_main_key_vk("Ctrl+PageDown"), Some(0x22));
            assert_eq!(parse_main_key_vk("Ctrl+Shift+1"), Some(0x31));
            assert_eq!(parse_main_key_vk("Alt+"), None);
        }

        #[test]
        fn mouse_trigger_button_maps_to_expected_win32_virtual_keys() {
            assert_eq!(mouse_trigger_button_vk(MouseTriggerButton::Disabled), None);
            assert_eq!(
                mouse_trigger_button_vk(MouseTriggerButton::MiddleClickHold),
                Some(0x04)
            );
            assert_eq!(
                mouse_trigger_button_vk(MouseTriggerButton::SideBackHold),
                Some(0x05)
            );
            assert_eq!(
                mouse_trigger_button_vk(MouseTriggerButton::SideForwardHold),
                Some(0x06)
            );
        }
    }
}

#[cfg(target_os = "windows")]
mod hook_engine {
    use std::time::{Duration, Instant};

    use cbx_model::{
        HotkeyEventKind, PassivePanelKeyEvent, ShortcutAction,
        classify_passive_overlay_key_with_residual,
    };
    use cbx_platform_shared::{
        CapturedHotkeyEvent, HotkeyModifiers, PlannedHookBinding, is_reserved_system_key,
    };

    use crate::ffi::kbd_hook::{
        RawKeyInput, VK_ESCAPE_U32, VK_F1_U32, VK_F12_U32, format_canonical_hotkey, is_modifier_vk,
        vk_to_canonical_key, vk_to_panel_key,
    };

    const SWALLOWED_VK_TTL: Duration = Duration::from_secs(3);

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct HookDecision {
        pub(super) suppress: bool,
        pub(super) send_win_mask: bool,
        pub(super) emit: Option<HotkeyEventKind>,
        pub(super) passive_key: Option<PassivePanelKeyEvent>,
    }

    impl HookDecision {
        const PASS: Self = Self {
            suppress: false,
            send_win_mask: false,
            emit: None,
            passive_key: None,
        };
    }

    const fn allows_passive_auto_repeat(ev: PassivePanelKeyEvent) -> bool {
        match ev {
            PassivePanelKeyEvent::TypeToSearch(_) => true,
            PassivePanelKeyEvent::Action(act) => matches!(
                act,
                ShortcutAction::SelectPrev
                    | ShortcutAction::SelectNext
                    | ShortcutAction::ExtendSelectionUp
                    | ShortcutAction::ExtendSelectionDown
                    | ShortcutAction::SelectPageUp
                    | ShortcutAction::SelectPageDown
                    | ShortcutAction::DeleteItem
                    | ShortcutAction::BackspaceDelete
            ),
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) struct CaptureDecision {
        pub(super) suppress: bool,
        pub(super) send_win_mask: bool,
        pub(super) event: Option<CapturedHotkeyEvent>,
    }

    impl CaptureDecision {
        const PASS: Self = Self {
            suppress: false,
            send_win_mask: false,
            event: None,
        };
    }

    /// Runtime hook state machine matching summon/fallback shortcuts and passive-overlay navigation
    /// using hook-stream logical modifiers and summon-chord residual modifier stripping.
    #[derive(Debug, Clone)]
    pub(super) struct HookDecisionEngine {
        bindings: Vec<PlannedHookBinding>,
        swallowed_vks: Vec<(u32, Instant)>,
    }

    impl HookDecisionEngine {
        pub(super) fn new(bindings: Vec<PlannedHookBinding>) -> Self {
            Self {
                bindings,
                swallowed_vks: Vec::new(),
            }
        }

        pub(super) fn reset_latched_state(&mut self) {
            self.swallowed_vks.clear();
        }

        pub(super) fn process(
            &mut self,
            input: RawKeyInput,
            passive_overlay_active: bool,
            residual_mods: HotkeyModifiers,
        ) -> HookDecision {
            self.process_at(input, passive_overlay_active, residual_mods, Instant::now())
        }

        pub(super) fn process_at(
            &mut self,
            input: RawKeyInput,
            passive_overlay_active: bool,
            residual_mods: HotkeyModifiers,
            now: Instant,
        ) -> HookDecision {
            if input.injection.is_self_synthesized() {
                return HookDecision::PASS;
            }

            self.swallowed_vks
                .retain(|(_, since)| now.saturating_duration_since(*since) < SWALLOWED_VK_TTL);

            if is_reserved_system_key(input.logical_mods, input.vk) {
                return HookDecision::PASS;
            }

            if !input.is_key_down {
                if let Some(pos) = self
                    .swallowed_vks
                    .iter()
                    .position(|&(vk, _)| vk == input.vk)
                {
                    self.swallowed_vks.swap_remove(pos);
                    return HookDecision {
                        suppress: true,
                        send_win_mask: false,
                        emit: None,
                        passive_key: None,
                    };
                }
                return HookDecision::PASS;
            }

            if is_modifier_vk(input.vk) {
                return HookDecision::PASS;
            }

            if let Some(binding) = self
                .bindings
                .iter()
                .find(|b| b.vk == input.vk && b.modifiers == input.logical_mods)
            {
                if let Some((_, since)) = self
                    .swallowed_vks
                    .iter_mut()
                    .find(|(vk, _)| *vk == input.vk)
                {
                    *since = now;
                    return HookDecision {
                        suppress: true,
                        send_win_mask: false,
                        emit: None,
                        passive_key: None,
                    };
                }

                self.swallowed_vks.push((input.vk, now));
                return HookDecision {
                    suppress: true,
                    // Disarm BOTH Windows Start-menu (`Win+*`) and `SC_KEYMENU` menu-bar focus
                    // steal (`Alt+*`, e.g. Microsoft Edge `...` menu activation on `Alt` release).
                    send_win_mask: binding.modifiers.meta || binding.modifiers.alt,
                    emit: Some(binding.event),
                    passive_key: None,
                };
            }

            if passive_overlay_active && let Some(panel_key) = vk_to_panel_key(input.vk) {
                let mods = input.logical_mods;
                let is_alt_gr = mods.ctrl && mods.alt && !(residual_mods.ctrl || residual_mods.alt);
                let primary = mods.ctrl && !is_alt_gr;
                let alt = mods.alt && !is_alt_gr;
                if let Some(routed) = classify_passive_overlay_key_with_residual(
                    panel_key,
                    primary,
                    mods.shift,
                    alt,
                    mods.meta,
                    residual_mods.ctrl,
                    residual_mods.shift,
                    residual_mods.alt,
                    residual_mods.meta,
                ) {
                    let mask_residual_menu =
                        (mods.meta && residual_mods.meta) || (mods.alt && residual_mods.alt);
                    if let Some((_, since)) = self
                        .swallowed_vks
                        .iter_mut()
                        .find(|(vk, _)| *vk == input.vk)
                    {
                        *since = now;
                        return HookDecision {
                            suppress: true,
                            send_win_mask: false,
                            emit: None,
                            passive_key: allows_passive_auto_repeat(routed).then_some(routed),
                        };
                    }
                    self.swallowed_vks.push((input.vk, now));
                    return HookDecision {
                        suppress: true,
                        send_win_mask: mask_residual_menu,
                        emit: None,
                        passive_key: Some(routed),
                    };
                }
            }

            HookDecision::PASS
        }
    }

    #[derive(Debug, Default, Clone)]
    pub(super) struct CaptureDecisionEngine {
        swallowed_vks: Vec<(u32, Instant)>,
    }

    impl CaptureDecisionEngine {
        pub(super) fn new() -> Self {
            Self {
                swallowed_vks: Vec::new(),
            }
        }

        pub(super) fn process(&mut self, input: RawKeyInput) -> CaptureDecision {
            self.process_at(input, Instant::now())
        }

        pub(super) fn process_at(&mut self, input: RawKeyInput, now: Instant) -> CaptureDecision {
            if input.injection.is_self_synthesized() {
                return CaptureDecision::PASS;
            }

            self.swallowed_vks
                .retain(|(_, since)| now.saturating_duration_since(*since) < SWALLOWED_VK_TTL);

            if !input.is_key_down {
                if let Some(pos) = self
                    .swallowed_vks
                    .iter()
                    .position(|&(vk, _)| vk == input.vk)
                {
                    self.swallowed_vks.swap_remove(pos);
                    return CaptureDecision {
                        suppress: true,
                        send_win_mask: false,
                        event: None,
                    };
                }
                return CaptureDecision::PASS;
            }

            if is_modifier_vk(input.vk) {
                return CaptureDecision::PASS;
            }

            if is_reserved_system_key(input.logical_mods, input.vk) {
                let key_label = vk_to_canonical_key(input.vk).unwrap_or("Key");
                let spec = format_canonical_hotkey(input.logical_mods, key_label);
                return CaptureDecision {
                    suppress: false,
                    send_win_mask: false,
                    event: Some(CapturedHotkeyEvent::ReservedBlocked(spec)),
                };
            }

            if let Some((_, since)) = self
                .swallowed_vks
                .iter_mut()
                .find(|(vk, _)| *vk == input.vk)
            {
                *since = now;
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: false,
                    event: None,
                };
            }

            self.swallowed_vks.push((input.vk, now));

            if input.vk == VK_ESCAPE_U32 {
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: input.logical_mods.meta || input.logical_mods.alt,
                    event: Some(CapturedHotkeyEvent::Cancelled),
                };
            }

            let Some(canonical_key) = vk_to_canonical_key(input.vk) else {
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: input.logical_mods.meta || input.logical_mods.alt,
                    event: Some(CapturedHotkeyEvent::Unsupported(format!(
                        "VK_0x{:02X}",
                        input.vk
                    ))),
                };
            };

            let is_fn_key = (VK_F1_U32..=VK_F12_U32).contains(&input.vk);
            if !input.logical_mods.has_primary() && !is_fn_key {
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: false,
                    event: Some(CapturedHotkeyEvent::MissingModifier),
                };
            }

            let spec = format_canonical_hotkey(input.logical_mods, canonical_key);
            CaptureDecision {
                suppress: true,
                send_win_mask: input.logical_mods.meta || input.logical_mods.alt,
                event: Some(CapturedHotkeyEvent::Captured(spec)),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use cbx_model::KeyInjectionKind;
        use cbx_platform_shared::HotkeyModifiers;

        use crate::ffi::kbd_hook::{
            PBT_APMRESUMEAUTOMATIC_PARAM, PBT_APMRESUMESUSPEND_PARAM, VK_DELETE_U32,
            WM_POWERBROADCAST_MSG, is_power_resume_event,
        };

        use super::*;

        const VK_L_CODE: u32 = 0x4C;
        const WIN_ONLY: HotkeyModifiers = HotkeyModifiers {
            ctrl: false,
            alt: false,
            shift: false,
            meta: true,
        };
        const ALT_ONLY: HotkeyModifiers = HotkeyModifiers {
            ctrl: false,
            alt: true,
            shift: false,
            meta: false,
        };
        const CTRL_ALT: HotkeyModifiers = HotkeyModifiers {
            ctrl: true,
            alt: true,
            shift: false,
            meta: false,
        };
        const NO_MODS: HotkeyModifiers = HotkeyModifiers::NONE;

        #[test]
        fn counterexample_issue63_alt_summon_emits_menu_mask_and_strips_residual_alt_on_down_arrow()
        {
            let mut engine = HookDecisionEngine::new(vec![PlannedHookBinding {
                event: HotkeyEventKind::TogglePanelPressed,
                modifiers: ALT_ONLY,
                vk: 0xBF, // `/`
            }]);
            let t0 = Instant::now();

            // 1. `Alt+/` in hook sends `VK_WIN_MASK` (`send_win_mask == true`) so releasing `Alt`
            //    never activates Microsoft Edge's `...` menu bar (`SC_KEYMENU`).
            let summon = engine.process_at(
                RawKeyInput {
                    vk: 0xBF,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: ALT_ONLY,
                },
                false,
                NO_MODS,
                t0,
            );
            assert!(summon.suppress);
            assert!(summon.send_win_mask);
            assert_eq!(summon.emit, Some(HotkeyEventKind::TogglePanelPressed));

            // 2. User immediately taps `Down` (`0x28`) while `Alt` is STILL held from `Alt+/`:
            //    `residual_mods = ALT_ONLY` strips residual `Alt` and routes `SelectNext`!
            let nav_with_residual = engine.process_at(
                RawKeyInput {
                    vk: 0x28,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: ALT_ONLY,
                },
                true,
                ALT_ONLY,
                t0 + Duration::from_millis(12),
            );
            assert!(nav_with_residual.suppress);
            assert_eq!(
                nav_with_residual.passive_key,
                Some(PassivePanelKeyEvent::Action(ShortcutAction::SelectNext))
            );

            // 3. External remapper (`KeyInjectionKind::ExternalInjected`) injecting `Down` with
            //    clean logical modifiers is also captured and routed to `SelectNext`.
            let _ = engine.process_at(
                RawKeyInput {
                    vk: 0x28,
                    is_key_down: false,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: NO_MODS,
                },
                true,
                NO_MODS,
                t0 + Duration::from_millis(24),
            );
            let remapped_down = engine.process_at(
                RawKeyInput {
                    vk: 0x28,
                    is_key_down: true,
                    injection: KeyInjectionKind::ExternalInjected,
                    logical_mods: NO_MODS,
                },
                true,
                NO_MODS,
                t0 + Duration::from_millis(36),
            );
            assert!(remapped_down.suppress);
            assert_eq!(
                remapped_down.passive_key,
                Some(PassivePanelKeyEvent::Action(ShortcutAction::SelectNext))
            );
        }

        #[test]
        fn runtime_hook_engine_emits_once_suppresses_repeat_and_evicts_stale_latch() {
            let mut engine = HookDecisionEngine::new(vec![PlannedHookBinding {
                event: HotkeyEventKind::TogglePanelPressed,
                modifiers: WIN_ONLY,
                vk: 0x56,
            }]);
            let t0 = Instant::now();

            let first = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: WIN_ONLY,
                },
                false,
                NO_MODS,
                t0,
            );
            assert!(first.suppress);
            assert!(first.send_win_mask);
            assert_eq!(first.emit, Some(HotkeyEventKind::TogglePanelPressed));

            let repeat = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: WIN_ONLY,
                },
                false,
                NO_MODS,
                t0 + Duration::from_millis(120),
            );
            assert!(repeat.suppress);
            assert!(!repeat.send_win_mask);
            assert_eq!(repeat.emit, None);

            let recovered = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: WIN_ONLY,
                },
                false,
                NO_MODS,
                t0 + Duration::from_secs(4),
            );
            assert!(recovered.suppress);
            assert_eq!(recovered.emit, Some(HotkeyEventKind::TogglePanelPressed));

            let up = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: false,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: WIN_ONLY,
                },
                false,
                NO_MODS,
                t0 + Duration::from_secs(4) + Duration::from_millis(20),
            );
            assert!(up.suppress);
            assert_eq!(up.emit, None);
        }

        #[test]
        fn runtime_and_capture_engines_never_swallow_reserved_security_keys() {
            let mut runtime = HookDecisionEngine::new(vec![PlannedHookBinding {
                event: HotkeyEventKind::TogglePanelPressed,
                modifiers: WIN_ONLY,
                vk: VK_L_CODE,
            }]);
            let win_l = runtime.process(
                RawKeyInput {
                    vk: VK_L_CODE,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: WIN_ONLY,
                },
                true,
                NO_MODS,
            );
            assert!(!win_l.suppress);
            assert_eq!(win_l.emit, None);

            let mut capture = CaptureDecisionEngine::new();
            let cad = capture.process(RawKeyInput {
                vk: VK_DELETE_U32,
                is_key_down: true,
                injection: KeyInjectionKind::Hardware,
                logical_mods: CTRL_ALT,
            });
            assert!(!cad.suppress);
            assert_eq!(
                cad.event,
                Some(CapturedHotkeyEvent::ReservedBlocked(
                    "Ctrl+Alt+Delete".to_owned()
                ))
            );
        }

        #[test]
        fn capture_engine_handles_cancel_missing_modifier_fn_key_and_win_combo() {
            let mut capture = CaptureDecisionEngine::new();
            let t0 = Instant::now();

            let esc = capture.process_at(
                RawKeyInput {
                    vk: VK_ESCAPE_U32,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: NO_MODS,
                },
                t0,
            );
            assert!(esc.suppress);
            assert_eq!(esc.event, Some(CapturedHotkeyEvent::Cancelled));

            let bare_v = capture.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: NO_MODS,
                },
                t0 + Duration::from_millis(10),
            );
            assert!(bare_v.suppress);
            assert_eq!(bare_v.event, Some(CapturedHotkeyEvent::MissingModifier));

            let bare_f8 = capture.process_at(
                RawKeyInput {
                    vk: 0x77,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: NO_MODS,
                },
                t0 + Duration::from_millis(20),
            );
            assert!(bare_f8.suppress);
            assert_eq!(
                bare_f8.event,
                Some(CapturedHotkeyEvent::Captured("F8".to_owned()))
            );

            let win_e = capture.process_at(
                RawKeyInput {
                    vk: 0x45,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: WIN_ONLY,
                },
                t0 + Duration::from_millis(30),
            );
            assert!(win_e.suppress);
            assert!(win_e.send_win_mask);
            assert_eq!(
                win_e.event,
                Some(CapturedHotkeyEvent::Captured("Win+E".to_owned()))
            );
        }

        #[test]
        fn power_resume_and_passive_auto_repeat_rules_hold() {
            assert!(is_power_resume_event(
                WM_POWERBROADCAST_MSG,
                PBT_APMRESUMEAUTOMATIC_PARAM
            ));
            assert!(is_power_resume_event(
                WM_POWERBROADCAST_MSG,
                PBT_APMRESUMESUSPEND_PARAM
            ));
            assert!(!is_power_resume_event(WM_POWERBROADCAST_MSG, 0x0004));

            let mut engine = HookDecisionEngine::new(Vec::new());
            let t0 = Instant::now();
            let enter1 = engine.process_at(
                RawKeyInput {
                    vk: 0x0D,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: NO_MODS,
                },
                true,
                NO_MODS,
                t0,
            );
            assert_eq!(
                enter1.passive_key,
                Some(PassivePanelKeyEvent::Action(
                    ShortcutAction::PasteOrAutofill
                ))
            );
            let enter_rep = engine.process_at(
                RawKeyInput {
                    vk: 0x0D,
                    is_key_down: true,
                    injection: KeyInjectionKind::Hardware,
                    logical_mods: NO_MODS,
                },
                true,
                NO_MODS,
                t0 + Duration::from_millis(40),
            );
            assert!(enter_rep.suppress);
            assert_eq!(enter_rep.passive_key, None);
        }
    }
}

#[cfg(target_os = "windows")]
mod win_hotkey {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, SyncSender};

    use cbx_model::{HotkeyEventKind, NativeWindowHandle, PassivePanelKeyEvent, PlatformError};
    use cbx_platform_shared::{
        CapturedHotkeyEvent, GlobalHotkeyDispatchSlot, GlobalHotkeySlots,
        HotkeyCaptureSubscription, HotkeyRegistrationIssueCallback, HotkeySubscription,
        PassiveOverlayEpoch, PassiveOverlaySession, PassiveOverlayWakeupCallback,
        PlannedHookBinding, global_window_roles, is_reserved_system_key, parse_global_hotkey_spec,
        plan_and_register_global_hotkeys, resolve_hotkey_event,
    };
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

    use super::hook_engine::{CaptureDecisionEngine, HookDecisionEngine};
    use crate::ffi::kbd_hook::{
        LockFreePassiveKeyRing, LowLevelHookAction, LowLevelKeyHandler, LowLevelKeyboardHook,
        PowerAwareMessagePump, PowerResumePumpState, RawKeyInput, current_tick_ms,
        query_physical_modifiers, request_runtime_hook_chain_refresh, set_hotkey_wake_callback,
        set_passive_wake_callback, signal_passive_wake_lock_free,
    };
    use crate::ffi::win32_hwnd::is_hwnd_currently_visible_lock_free;

    static DISPATCH_SLOT: GlobalHotkeyDispatchSlot = GlobalHotkeyDispatchSlot::new();
    static PASSIVE_OVERLAY_SESSION: PassiveOverlaySession = PassiveOverlaySession::new();
    static PASSIVE_OVERLAY_KEY_RING: LockFreePassiveKeyRing = LockFreePassiveKeyRing::new();

    pub(super) fn set_passive_overlay_wakeup(wakeup: Option<PassiveOverlayWakeupCallback>) {
        set_passive_wake_callback(wakeup);
    }

    pub(super) fn arm_passive_overlay_summon() -> PassiveOverlayEpoch {
        request_runtime_hook_chain_refresh();
        PASSIVE_OVERLAY_SESSION.arm_summon_at(current_tick_ms(), query_physical_modifiers())
    }

    pub(super) fn commit_passive_overlay_visible(
        epoch: PassiveOverlayEpoch,
        main_handle: Option<NativeWindowHandle>,
    ) {
        let raw_hwnd = match main_handle {
            Some(NativeWindowHandle::Win32Hwnd(nz)) => nz.get() as usize,
            _ => global_window_roles().main_handle_lock_free(),
        };
        let _ = PASSIVE_OVERLAY_SESSION.commit_visible_hwnd(epoch, raw_hwnd);
    }

    pub(super) fn disarm_passive_overlay_capture() {
        let _ = PASSIVE_OVERLAY_SESSION.disarm();
        PASSIVE_OVERLAY_KEY_RING.clear();
    }

    pub(super) fn poll_passive_overlay_key() -> Option<PassivePanelKeyEvent> {
        PASSIVE_OVERLAY_KEY_RING.pop()
    }

    fn push_passive_overlay_key(ev: PassivePanelKeyEvent) {
        PASSIVE_OVERLAY_KEY_RING.push(ev);
        signal_passive_wake_lock_free();
    }

    struct HotkeyPumpThreadState {
        manager: GlobalHotKeyManager,
        registered: Vec<HotKey>,
    }

    pub(super) fn rebind_hotkeys_after_power_resume<U, R>(
        registered: &[HotKey],
        mut unregister_fn: U,
        mut register_fn: R,
    ) -> usize
    where
        U: FnMut(HotKey),
        R: FnMut(HotKey) -> Result<(), String>,
    {
        let mut rebound = 0usize;
        for &hk in registered {
            unregister_fn(hk);
            match register_fn(hk) {
                Ok(()) => rebound += 1,
                Err(err) => {
                    tracing::warn!(
                        hotkey_id = hk.id(),
                        error = %err,
                        "failed to rebind Windows RegisterHotKey slot after power resume"
                    );
                }
            }
        }
        rebound
    }

    impl PowerResumePumpState for HotkeyPumpThreadState {
        fn on_power_resume(&mut self) {
            if self.registered.is_empty() {
                return;
            }
            let manager = &self.manager;
            let rebound = rebind_hotkeys_after_power_resume(
                &self.registered,
                |hk| {
                    let _ = manager.unregister(hk);
                },
                |hk| manager.register(hk).map_err(|err| err.to_string()),
            );
            tracing::debug!(
                rebound,
                total = self.registered.len(),
                "rebound Windows RegisterHotKey slots after power resume"
            );
        }

        fn teardown(&mut self) {
            let _ = self.manager.unregister_all(&self.registered);
        }
    }

    struct RuntimeHookHandler {
        engine: HookDecisionEngine,
        tx: SyncSender<HotkeyEventKind>,
    }

    impl LowLevelKeyHandler for RuntimeHookHandler {
        fn on_key(&mut self, input: RawKeyInput) -> LowLevelHookAction {
            let now_ms = current_tick_ms();
            let fallback_main_hwnd = global_window_roles().main_handle_lock_free();
            let session_eval = PASSIVE_OVERLAY_SESSION.evaluate_hook_tick(
                input.injection,
                input.logical_mods,
                fallback_main_hwnd,
                is_hwnd_currently_visible_lock_free,
                || now_ms,
            );
            if session_eval.fail_open_disarmed {
                PASSIVE_OVERLAY_KEY_RING.clear();
            }
            let dec = self
                .engine
                .process(input, session_eval.active, session_eval.residual_mods);
            if let Some(ev) = dec.emit {
                if ev == HotkeyEventKind::TogglePanelPressed {
                    let main_visible = fallback_main_hwnd != 0
                        && is_hwnd_currently_visible_lock_free(fallback_main_hwnd);
                    PASSIVE_OVERLAY_SESSION.on_summon_hotkey_in_hook(
                        now_ms,
                        input.logical_mods,
                        !main_visible,
                    );
                }
                let _ = self.tx.try_send(ev);
                signal_passive_wake_lock_free();
            }
            if let Some(pev) = dec.passive_key {
                push_passive_overlay_key(pev);
            }
            LowLevelHookAction {
                suppress: dec.suppress,
                send_win_mask: dec.send_win_mask,
            }
        }

        fn on_power_resume(&mut self) {
            self.engine.reset_latched_state();
        }
    }

    struct WinHotkeyHook {
        hook: LowLevelKeyboardHook,
        rx: Receiver<HotkeyEventKind>,
    }

    impl WinHotkeyHook {
        fn start(bindings: Vec<PlannedHookBinding>) -> Result<Self, PlatformError> {
            let (tx, rx) = mpsc::sync_channel::<HotkeyEventKind>(32);
            let handler = Box::new(RuntimeHookHandler {
                engine: HookDecisionEngine::new(bindings),
                tx,
            });
            let hook = LowLevelKeyboardHook::start("clipboardx-hotkey-hook", true, handler)?;
            Ok(Self { hook, rx })
        }

        fn is_installed(&self) -> bool {
            self.hook.is_installed()
        }

        fn try_recv(&self) -> Option<HotkeyEventKind> {
            self.rx.try_recv().ok()
        }
    }

    struct CaptureHookHandler {
        engine: CaptureDecisionEngine,
        tx: SyncSender<CapturedHotkeyEvent>,
    }

    impl LowLevelKeyHandler for CaptureHookHandler {
        fn on_key(&mut self, input: RawKeyInput) -> LowLevelHookAction {
            let dec = self.engine.process(input);
            if let Some(ev) = dec.event {
                let _ = self.tx.try_send(ev);
            }
            LowLevelHookAction {
                suppress: dec.suppress,
                send_win_mask: dec.send_win_mask,
            }
        }
    }

    struct WinHotkeyCapture {
        _hook: LowLevelKeyboardHook,
        rx: Receiver<CapturedHotkeyEvent>,
    }

    impl WinHotkeyCapture {
        fn start() -> Result<Option<Self>, PlatformError> {
            let (tx, rx) = mpsc::sync_channel::<CapturedHotkeyEvent>(8);
            let handler = Box::new(CaptureHookHandler {
                engine: CaptureDecisionEngine::new(),
                tx,
            });
            let hook = LowLevelKeyboardHook::start("clipboardx-hotkey-capture", false, handler)?;
            Ok(Some(Self { _hook: hook, rx }))
        }
    }

    impl HotkeyCaptureSubscription for WinHotkeyCapture {
        fn try_recv(&self) -> Option<CapturedHotkeyEvent> {
            self.rx.try_recv().ok()
        }
    }

    const TOGGLE_SOURCE_BIT: u64 = 1u64 << 63;

    struct WinHotkeySubscription {
        _pump: PowerAwareMessagePump,
        bindings: Vec<(u32, HotkeyEventKind)>,
        has_hook_bindings: bool,
        hook: Option<WinHotkeyHook>,
        owns_dispatch: AtomicBool,
        last_toggle_stamp: AtomicU64,
    }

    impl WinHotkeySubscription {
        fn try_claim_dispatch(&self) -> bool {
            if self.owns_dispatch.load(Ordering::Acquire) {
                return true;
            }
            if DISPATCH_SLOT.ensure_single_dispatcher() {
                self.owns_dispatch.store(true, Ordering::Release);
                true
            } else {
                false
            }
        }

        fn accept_event(&self, kind: HotkeyEventKind, from_hook: bool) -> bool {
            if kind != HotkeyEventKind::TogglePanelPressed {
                return true;
            }
            let now_ms = current_tick_ms() & !TOGGLE_SOURCE_BIT;
            let prev = self.last_toggle_stamp.load(Ordering::Acquire);
            let prev_from_hook = (prev & TOGGLE_SOURCE_BIT) != 0;
            let prev_tick = prev & !TOGGLE_SOURCE_BIT;
            if super::should_dedup_dual_channel_toggle(prev_from_hook, prev_tick, from_hook, now_ms)
            {
                return false;
            }
            let next = now_ms | if from_hook { TOGGLE_SOURCE_BIT } else { 0 };
            self.last_toggle_stamp.store(next, Ordering::Release);
            true
        }
    }

    impl HotkeySubscription for WinHotkeySubscription {
        fn poll_event(&self) -> Option<HotkeyEventKind> {
            if let Some(hook) = self.hook.as_ref() {
                while let Some(kind) = hook.try_recv() {
                    if self.accept_event(kind, true) {
                        return Some(kind);
                    }
                }
            }
            if self.try_claim_dispatch() {
                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    if ev.state != HotKeyState::Pressed {
                        continue;
                    }
                    if let Some(kind) = resolve_hotkey_event(&self.bindings, ev.id)
                        && self.accept_event(kind, false)
                    {
                        return Some(kind);
                    }
                }
            }
            None
        }

        fn is_system_hook_active(&self) -> bool {
            self.has_hook_bindings && self.hook.as_ref().is_some_and(WinHotkeyHook::is_installed)
        }

        fn set_wakeup_callback(&self, callback: Arc<dyn Fn() + Send + Sync + 'static>) -> bool {
            set_hotkey_wake_callback(Some(callback));
            true
        }
    }

    impl Drop for WinHotkeySubscription {
        fn drop(&mut self) {
            self.hook = None;
            set_hotkey_wake_callback(None);
            if self.owns_dispatch.swap(false, Ordering::AcqRel) {
                DISPATCH_SLOT.release_dispatcher();
            }
        }
    }

    struct HotkeyPumpMeta {
        bindings: Vec<(u32, HotkeyEventKind)>,
        hook_bindings: Vec<PlannedHookBinding>,
    }

    /// Returns the bindings the `WH_KEYBOARD_LL` hook is started with: every `RegisterHotKey`
    /// fallback binding plus, unless one already exists, the primary summon chord. The summon
    /// chord stays registered through `RegisterHotKey` as well, for conflict detection and the
    /// UIPI elevated-foreground fallback, while the hook pre-arms `PassiveOverlaySession` at 0ms
    /// and injects `VK_WIN_MASK` (`0xE8`) to suppress `Alt` menu-bar focus steal in browsers.
    pub(super) fn resolve_effective_hook_bindings(
        mut hook_bindings: Vec<PlannedHookBinding>,
        toggle_spec: &str,
    ) -> Vec<PlannedHookBinding> {
        if !toggle_spec.is_empty()
            && let Ok(parsed) = parse_global_hotkey_spec(toggle_spec)
            && !is_reserved_system_key(parsed.modifiers, parsed.vk)
            && !hook_bindings
                .iter()
                .any(|b| b.event == HotkeyEventKind::TogglePanelPressed)
        {
            hook_bindings.push(PlannedHookBinding {
                event: HotkeyEventKind::TogglePanelPressed,
                modifiers: parsed.modifiers,
                vk: parsed.vk,
            });
        }
        hook_bindings
    }

    pub(super) fn register_global_hotkeys(
        slots: &GlobalHotkeySlots,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        let slots_owned = slots.clone();
        let toggle_spec = slots.toggle.trim().to_owned();

        let (pump, meta) = PowerAwareMessagePump::start("clipboardx-hotkey-pump", move || {
            let manager = GlobalHotKeyManager::new().map_err(|err| {
                PlatformError::hotkey(format!("init hotkey manager failed: {err}"))
            })?;
            let plan = plan_and_register_global_hotkeys(
                &slots_owned,
                required_slot,
                true,
                &on_issue,
                |hk| manager.register(hk).map_err(|err| err.to_string()),
                |regs| {
                    let _ = manager.unregister_all(regs);
                },
            )?;
            let state: Box<dyn PowerResumePumpState> = Box::new(HotkeyPumpThreadState {
                manager,
                registered: plan.registered,
            });
            let meta = HotkeyPumpMeta {
                bindings: plan.bindings,
                hook_bindings: plan.hook_bindings,
            };
            Ok((state, meta))
        })?;

        // The hook is always started with the effective list (fallback bindings plus the primary
        // summon chord), so "system hook active" must be derived from that same list. Deriving it
        // from the fallback list alone reported an inactive hook whenever every `RegisterHotKey`
        // registration succeeded, even though the low-level hook was running.
        let effective_hook_bindings =
            resolve_effective_hook_bindings(meta.hook_bindings, &toggle_spec);
        let has_hook_bindings = !effective_hook_bindings.is_empty();

        let sub = WinHotkeySubscription {
            _pump: pump,
            bindings: meta.bindings,
            has_hook_bindings,
            hook: Some(WinHotkeyHook::start(effective_hook_bindings)?),
            owns_dispatch: AtomicBool::new(false),
            last_toggle_stamp: AtomicU64::new(0),
        };
        sub.owns_dispatch
            .store(DISPATCH_SLOT.ensure_single_dispatcher(), Ordering::Release);
        Ok(Box::new(sub))
    }

    pub(super) fn start_hotkey_capture()
    -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        let maybe_capture = WinHotkeyCapture::start()?;
        Ok(maybe_capture.map(|cap| Box::new(cap) as Box<dyn HotkeyCaptureSubscription>))
    }

    #[cfg(test)]
    mod tests {
        use cbx_platform_shared::parse_hotkey;

        use super::*;

        #[test]
        fn power_resume_rebinds_every_registered_hotkey_slot_in_order() -> Result<(), PlatformError>
        {
            let hk1 = parse_hotkey("Alt+V")?;
            let hk2 = parse_hotkey("Ctrl+\\")?;
            let log = std::cell::RefCell::new(Vec::<(&'static str, u32)>::new());
            let count = rebind_hotkeys_after_power_resume(
                &[hk1, hk2],
                |hk| log.borrow_mut().push(("unregister", hk.id())),
                |hk| {
                    log.borrow_mut().push(("register", hk.id()));
                    if hk.id() == hk2.id() {
                        Err("occupied".to_owned())
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(count, 1);
            assert_eq!(
                log.into_inner(),
                vec![
                    ("unregister", hk1.id()),
                    ("register", hk1.id()),
                    ("unregister", hk2.id()),
                    ("register", hk2.id()),
                ]
            );
            Ok(())
        }

        #[test]
        fn counterexample_primary_toggle_chord_alone_keeps_the_system_hook_reported_active() {
            // Every RegisterHotKey registration succeeded, so there is no fallback binding. The
            // low-level hook still runs for the primary summon chord, and the "hook active" flag
            // (derived from this effective list) must therefore be true.
            let effective = resolve_effective_hook_bindings(Vec::new(), "Ctrl+Shift+V");
            assert!(
                effective
                    .iter()
                    .any(|b| b.event == HotkeyEventKind::TogglePanelPressed),
                "primary summon chord must always be served by the low-level hook"
            );
            assert!(!effective.is_empty());

            // An existing toggle binding is never duplicated.
            let merged = resolve_effective_hook_bindings(effective, "Ctrl+Shift+V");
            assert_eq!(merged.len(), 1);

            // Empty or unparseable specs and reserved system shortcuts add no hook binding.
            assert!(resolve_effective_hook_bindings(Vec::new(), "").is_empty());
            assert!(resolve_effective_hook_bindings(Vec::new(), "not-a-hotkey").is_empty());
            assert!(resolve_effective_hook_bindings(Vec::new(), "Win+L").is_empty());
        }
    }
}

#[cfg(target_os = "windows")]
impl InputBackend for WinInputBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        sim::is_hotkey_modifier_held(hotkey_spec)
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        sim::is_hotkey_main_key_held(hotkey_spec)
    }

    fn are_any_modifiers_held(&self) -> bool {
        sim::are_any_modifiers_held()
    }

    fn is_left_mouse_button_down(&self) -> bool {
        sim::is_left_mouse_button_down()
    }

    fn is_any_mouse_button_down(&self) -> bool {
        sim::is_any_mouse_button_down()
    }

    fn is_mouse_trigger_button_down(&self, button: MouseTriggerButton) -> bool {
        sim::is_mouse_trigger_button_down(button)
    }

    fn is_accessibility_trusted(&self) -> bool {
        true
    }

    fn send_native_paste_with_shortcut(
        &self,
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        Some(sim::send_native_paste_chord(shortcut))
    }

    fn send_native_key_tap(&self, key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        Some(sim::send_native_key_tap(key))
    }

    fn register_global_hotkeys(
        &self,
        slots: &GlobalHotkeySlots,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        win_hotkey::register_global_hotkeys(slots, required_slot, on_issue)
    }

    fn start_hotkey_capture(
        &self,
    ) -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        win_hotkey::start_hotkey_capture()
    }

    fn set_passive_overlay_wakeup(&self, wakeup: Option<PassiveOverlayWakeupCallback>) {
        win_hotkey::set_passive_overlay_wakeup(wakeup);
    }

    fn arm_passive_overlay_summon(&self) -> cbx_platform_shared::PassiveOverlayEpoch {
        win_hotkey::arm_passive_overlay_summon()
    }

    fn commit_passive_overlay_visible(
        &self,
        epoch: cbx_platform_shared::PassiveOverlayEpoch,
        main_handle: Option<NativeWindowHandle>,
    ) {
        win_hotkey::commit_passive_overlay_visible(epoch, main_handle);
    }

    fn disarm_passive_overlay_capture(&self) {
        win_hotkey::disarm_passive_overlay_capture();
    }

    fn poll_passive_overlay_key(&self) -> Option<PassivePanelKeyEvent> {
        win_hotkey::poll_passive_overlay_key()
    }
}

#[cfg(not(target_os = "windows"))]
impl InputBackend for WinInputBackend {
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

    fn is_mouse_trigger_button_down(&self, _button: MouseTriggerButton) -> bool {
        false
    }

    fn is_accessibility_trusted(&self) -> bool {
        false
    }

    fn send_native_paste_with_shortcut(
        &self,
        _shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        None
    }

    fn send_native_key_tap(&self, _key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        None
    }

    fn register_global_hotkeys(
        &self,
        _slots: &GlobalHotkeySlots,
        _required_slot: Option<HotkeyEventKind>,
        _on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        Err(PlatformError::unsupported(
            "Windows input backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn start_hotkey_capture(
        &self,
    ) -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexample_issue63_dual_channel_toggle_dedup_suppresses_echo_but_keeps_double_tap() {
        // Simultaneous `WH_KEYBOARD_LL` (hook=true) + `WM_HOTKEY` (hook=false) within 10ms: deduped.
        assert!(should_dedup_dual_channel_toggle(true, 1_000, false, 1_010));
        assert!(should_dedup_dual_channel_toggle(false, 1_000, true, 1_025));

        // Rapid human double-tap on the SAME channel (`hook=true` -> `hook=true` at +20ms): NOT deduped!
        assert!(!should_dedup_dual_channel_toggle(true, 1_000, true, 1_020));

        // Cross-channel event after >= 45ms window: NOT deduped!
        assert!(!should_dedup_dual_channel_toggle(true, 1_000, false, 1_050));
        assert!(!should_dedup_dual_channel_toggle(false, 0, true, 10));
    }
}
