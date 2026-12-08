//! Windows physical key/mouse polling, atomic `SendInput` paste/key synthesis, three-slot
//! `global-hotkey` registration, and `WH_KEYBOARD_LL` low-level hook fallback for `Win+*` shortcuts.

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_platform_shared::{
    HotkeyCaptureSubscription, HotkeyRegistrationIssueCallback, HotkeySubscription, InputBackend,
    PasteShortcut,
};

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
    use cbx_model::{PlatformError, SimulatedKey};
    use cbx_platform_shared::{
        PasteShortcut, parse_hotkey_spec, split_hotkey_spec, windows_vk_for_key,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_RETURN,
        VK_RWIN, VK_SHIFT, VK_TAB, VK_V,
    };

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

    fn make_keyboard_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    fn build_ctrl_v_inputs() -> [INPUT; 4] {
        [
            make_keyboard_input(VK_CONTROL, false),
            make_keyboard_input(VK_V, false),
            make_keyboard_input(VK_V, true),
            make_keyboard_input(VK_CONTROL, true),
        ]
    }

    fn build_ctrl_shift_v_inputs() -> [INPUT; 6] {
        [
            make_keyboard_input(VK_CONTROL, false),
            make_keyboard_input(VK_SHIFT, false),
            make_keyboard_input(VK_V, false),
            make_keyboard_input(VK_V, true),
            make_keyboard_input(VK_SHIFT, true),
            make_keyboard_input(VK_CONTROL, true),
        ]
    }

    fn build_key_tap_inputs(key: SimulatedKey) -> [INPUT; 2] {
        let vk = match key {
            SimulatedKey::Tab => VK_TAB,
            SimulatedKey::Enter => VK_RETURN,
        };
        [
            make_keyboard_input(vk, false),
            make_keyboard_input(vk, true),
        ]
    }

    pub(super) fn send_native_paste_chord(shortcut: PasteShortcut) -> Result<(), PlatformError> {
        match shortcut {
            PasteShortcut::PrimaryV => {
                let inputs = build_ctrl_v_inputs();
                // SAFETY: `inputs` is a fully initialized 4-element `INPUT_KEYBOARD` stack array whose
                // element size matches `size_of::<INPUT>()`; atomic injection guarantees paired keydown/keyup.
                let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
                if sent != inputs.len() as u32 {
                    return Err(PlatformError::InputSimulation(format!(
                        "SendInput(Ctrl+V) injected {sent}/{} events",
                        inputs.len()
                    )));
                }
                Ok(())
            }
            PasteShortcut::CtrlShiftV => {
                let inputs = build_ctrl_shift_v_inputs();
                // SAFETY: `inputs` is a fully initialized 6-element `INPUT_KEYBOARD` stack array whose
                // element size matches `size_of::<INPUT>()`; atomic injection guarantees paired keydown/keyup
                // in strict LIFO release order (V -> Shift -> Control).
                let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
                if sent != inputs.len() as u32 {
                    return Err(PlatformError::InputSimulation(format!(
                        "SendInput(Ctrl+Shift+V) injected {sent}/{} events",
                        inputs.len()
                    )));
                }
                Ok(())
            }
        }
    }

    pub(super) fn send_native_key_tap(key: SimulatedKey) -> Result<(), PlatformError> {
        let inputs = build_key_tap_inputs(key);
        // SAFETY: `inputs` is a fully initialized 2-element `INPUT_KEYBOARD` stack array whose
        // element size matches `size_of::<INPUT>()`; atomic injection guarantees paired keydown/keyup.
        let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
        if sent != inputs.len() as u32 {
            return Err(PlatformError::InputSimulation(format!(
                "SendInput({key:?}) injected {sent}/{} events",
                inputs.len()
            )));
        }
        Ok(())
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
        fn native_ctrl_v_input_batch_is_atomic_and_uses_vk_codes() {
            let inputs = build_ctrl_v_inputs();
            assert_eq!(inputs.len(), 4);
            // SAFETY: `build_ctrl_v_inputs` initializes all 4 entries as `INPUT_KEYBOARD` (`ki`).
            unsafe {
                assert_eq!(inputs[0].Anonymous.ki.wVk, VK_CONTROL);
                assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
                assert_eq!(inputs[1].Anonymous.ki.wVk, VK_V);
                assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
                assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
                assert_eq!(inputs[2].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
                assert_eq!(inputs[3].Anonymous.ki.wVk, VK_CONTROL);
                assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            }
        }

        #[test]
        fn native_ctrl_shift_v_input_batch_releases_modifiers_in_reverse_order() {
            let inputs = build_ctrl_shift_v_inputs();
            assert_eq!(inputs.len(), 6);
            // SAFETY: `build_ctrl_shift_v_inputs` initializes all 6 entries as `INPUT_KEYBOARD` (`ki`).
            unsafe {
                assert_eq!(inputs[0].Anonymous.ki.wVk, VK_CONTROL);
                assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
                assert_eq!(inputs[1].Anonymous.ki.wVk, VK_SHIFT);
                assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
                assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
                assert_eq!(inputs[2].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
                assert_eq!(inputs[3].Anonymous.ki.wVk, VK_V);
                assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
                assert_eq!(inputs[4].Anonymous.ki.wVk, VK_SHIFT);
                assert_eq!(inputs[4].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
                assert_eq!(inputs[5].Anonymous.ki.wVk, VK_CONTROL);
                assert_eq!(inputs[5].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            }
        }

        #[test]
        fn native_key_tap_input_batch_is_atomic_for_tab_and_enter() {
            for (key, expected_vk) in [
                (SimulatedKey::Tab, VK_TAB),
                (SimulatedKey::Enter, VK_RETURN),
            ] {
                let inputs = build_key_tap_inputs(key);
                assert_eq!(inputs.len(), 2);
                // SAFETY: `build_key_tap_inputs` initializes both entries as `INPUT_KEYBOARD` (`ki`).
                unsafe {
                    assert_eq!(inputs[0].Anonymous.ki.wVk, expected_vk);
                    assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
                    assert_eq!(inputs[1].Anonymous.ki.wVk, expected_vk);
                    assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
                }
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod hook_engine {
    use std::time::{Duration, Instant};

    use cbx_model::HotkeyEventKind;
    use cbx_platform_shared::{
        CapturedHotkeyEvent, HotkeyModifiers, PlannedHookBinding, is_reserved_system_key,
    };

    use crate::ffi::kbd_hook::RawKeyInput;

    const VK_BACK: u32 = 0x08;
    const VK_TAB: u32 = 0x09;
    const VK_RETURN: u32 = 0x0D;
    const VK_SHIFT: u32 = 0x10;
    const VK_CONTROL: u32 = 0x11;
    const VK_MENU: u32 = 0x12;
    const VK_CAPITAL: u32 = 0x14;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_SPACE: u32 = 0x20;
    const VK_PRIOR: u32 = 0x21;
    const VK_NEXT: u32 = 0x22;
    const VK_END: u32 = 0x23;
    const VK_HOME: u32 = 0x24;
    const VK_LEFT: u32 = 0x25;
    const VK_UP: u32 = 0x26;
    const VK_RIGHT: u32 = 0x27;
    const VK_DOWN: u32 = 0x28;
    const VK_INSERT: u32 = 0x2D;
    const VK_DELETE: u32 = 0x2E;
    const VK_LWIN: u32 = 0x5B;
    const VK_RWIN: u32 = 0x5C;
    const VK_F1: u32 = 0x70;
    const VK_F12: u32 = 0x7B;
    const VK_LSHIFT: u32 = 0xA0;
    const VK_RSHIFT: u32 = 0xA1;
    const VK_LCONTROL: u32 = 0xA2;
    const VK_RCONTROL: u32 = 0xA3;
    const VK_LMENU: u32 = 0xA4;
    const VK_RMENU: u32 = 0xA5;
    const VK_OEM_1: u32 = 0xBA;
    const VK_OEM_PLUS: u32 = 0xBB;
    const VK_OEM_COMMA: u32 = 0xBC;
    const VK_OEM_MINUS: u32 = 0xBD;
    const VK_OEM_PERIOD: u32 = 0xBE;
    const VK_OEM_2: u32 = 0xBF;
    const VK_OEM_3: u32 = 0xC0;
    const VK_OEM_4: u32 = 0xDB;
    const VK_OEM_5: u32 = 0xDC;
    const VK_OEM_6: u32 = 0xDD;
    const VK_OEM_7: u32 = 0xDE;

    /// Maximum time a swallowed virtual-key stays latched without seeing its paired `KEYUP`.
    const SWALLOWED_VK_TTL: Duration = Duration::from_secs(3);

    /// Output of [`HookDecisionEngine::process`].
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) struct HookDecision {
        pub(super) suppress: bool,
        pub(super) send_win_mask: bool,
        pub(super) emit: Option<HotkeyEventKind>,
    }

    impl HookDecision {
        const PASS: Self = Self {
            suppress: false,
            send_win_mask: false,
            emit: None,
        };
    }

    /// Output of [`CaptureDecisionEngine::process`].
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

    const fn is_modifier_vk(vk: u32) -> bool {
        matches!(
            vk,
            VK_SHIFT
                | VK_CONTROL
                | VK_MENU
                | VK_CAPITAL
                | VK_LWIN
                | VK_RWIN
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_LMENU
                | VK_RMENU
        )
    }

    fn format_canonical_hotkey(mods: HotkeyModifiers, canonical_key: &str) -> String {
        let mut parts = Vec::with_capacity(5);
        if mods.ctrl {
            parts.push("Ctrl");
        }
        if mods.alt {
            parts.push("Alt");
        }
        if mods.shift {
            parts.push("Shift");
        }
        if mods.meta {
            parts.push("Win");
        }
        parts.push(canonical_key);
        parts.join("+")
    }

    /// Maps a Win32 virtual-key code back into its canonical ClipboardX hotkey display token.
    fn vk_to_canonical_key(vk: u32) -> Option<&'static str> {
        match vk {
            0x41 => Some("A"),
            0x42 => Some("B"),
            0x43 => Some("C"),
            0x44 => Some("D"),
            0x45 => Some("E"),
            0x46 => Some("F"),
            0x47 => Some("G"),
            0x48 => Some("H"),
            0x49 => Some("I"),
            0x4A => Some("J"),
            0x4B => Some("K"),
            0x4C => Some("L"),
            0x4D => Some("M"),
            0x4E => Some("N"),
            0x4F => Some("O"),
            0x50 => Some("P"),
            0x51 => Some("Q"),
            0x52 => Some("R"),
            0x53 => Some("S"),
            0x54 => Some("T"),
            0x55 => Some("U"),
            0x56 => Some("V"),
            0x57 => Some("W"),
            0x58 => Some("X"),
            0x59 => Some("Y"),
            0x5A => Some("Z"),
            0x30 => Some("0"),
            0x31 => Some("1"),
            0x32 => Some("2"),
            0x33 => Some("3"),
            0x34 => Some("4"),
            0x35 => Some("5"),
            0x36 => Some("6"),
            0x37 => Some("7"),
            0x38 => Some("8"),
            0x39 => Some("9"),
            0x70 => Some("F1"),
            0x71 => Some("F2"),
            0x72 => Some("F3"),
            0x73 => Some("F4"),
            0x74 => Some("F5"),
            0x75 => Some("F6"),
            0x76 => Some("F7"),
            0x77 => Some("F8"),
            0x78 => Some("F9"),
            0x79 => Some("F10"),
            0x7A => Some("F11"),
            0x7B => Some("F12"),
            VK_SPACE => Some("Space"),
            VK_TAB => Some("Tab"),
            VK_RETURN => Some("Enter"),
            VK_BACK => Some("Backspace"),
            VK_INSERT => Some("Insert"),
            VK_DELETE => Some("Delete"),
            VK_HOME => Some("Home"),
            VK_END => Some("End"),
            VK_PRIOR => Some("PageUp"),
            VK_NEXT => Some("PageDown"),
            VK_UP => Some("Up"),
            VK_DOWN => Some("Down"),
            VK_LEFT => Some("Left"),
            VK_RIGHT => Some("Right"),
            VK_OEM_5 => Some("\\"),
            VK_OEM_3 => Some("`"),
            VK_OEM_MINUS => Some("-"),
            VK_OEM_PLUS => Some("="),
            VK_OEM_4 => Some("["),
            VK_OEM_6 => Some("]"),
            VK_OEM_1 => Some(";"),
            VK_OEM_7 => Some("'"),
            VK_OEM_COMMA => Some(","),
            VK_OEM_PERIOD => Some("."),
            VK_OEM_2 => Some("/"),
            _ => None,
        }
    }

    /// Runtime hook state machine matching overridden `Win+*` shortcuts while suppressing auto-repeat.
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

        pub(super) fn process(&mut self, input: RawKeyInput) -> HookDecision {
            self.process_at(input, Instant::now())
        }

        pub(super) fn process_at(&mut self, input: RawKeyInput, now: Instant) -> HookDecision {
            if input.is_injected_self {
                return HookDecision::PASS;
            }

            self.swallowed_vks
                .retain(|(_, since)| now.saturating_duration_since(*since) < SWALLOWED_VK_TTL);

            if is_reserved_system_key(input.physical_mods, input.vk) {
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
                    };
                }
                return HookDecision::PASS;
            }

            if is_modifier_vk(input.vk) {
                return HookDecision::PASS;
            }

            let Some(binding) = self
                .bindings
                .iter()
                .find(|b| b.vk == input.vk && b.modifiers == input.physical_mods)
            else {
                return HookDecision::PASS;
            };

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
                };
            }

            self.swallowed_vks.push((input.vk, now));
            HookDecision {
                suppress: true,
                send_win_mask: binding.modifiers.meta,
                emit: Some(binding.event),
            }
        }
    }

    /// Recording state machine used while capturing a custom shortcut in Settings.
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
            if input.is_injected_self {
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

            if is_reserved_system_key(input.physical_mods, input.vk) {
                let key_label = vk_to_canonical_key(input.vk).unwrap_or("Key");
                let spec = format_canonical_hotkey(input.physical_mods, key_label);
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

            if input.vk == VK_ESCAPE {
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: input.physical_mods.meta,
                    event: Some(CapturedHotkeyEvent::Cancelled),
                };
            }

            let Some(canonical_key) = vk_to_canonical_key(input.vk) else {
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: input.physical_mods.meta,
                    event: Some(CapturedHotkeyEvent::Unsupported(format!(
                        "VK_0x{:02X}",
                        input.vk
                    ))),
                };
            };

            let is_fn_key = (VK_F1..=VK_F12).contains(&input.vk);
            if !input.physical_mods.has_primary() && !is_fn_key {
                return CaptureDecision {
                    suppress: true,
                    send_win_mask: false,
                    event: Some(CapturedHotkeyEvent::MissingModifier),
                };
            }

            let spec = format_canonical_hotkey(input.physical_mods, canonical_key);
            CaptureDecision {
                suppress: true,
                send_win_mask: input.physical_mods.meta,
                event: Some(CapturedHotkeyEvent::Captured(spec)),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use crate::ffi::kbd_hook::{
            PBT_APMRESUMEAUTOMATIC_PARAM, PBT_APMRESUMESUSPEND_PARAM, WM_POWERBROADCAST_MSG,
            is_power_resume_event,
        };

        use super::*;

        const VK_L_CODE: u32 = 0x4C;

        const WIN_ONLY: HotkeyModifiers = HotkeyModifiers {
            ctrl: false,
            alt: false,
            shift: false,
            meta: true,
        };

        const CTRL_ALT: HotkeyModifiers = HotkeyModifiers {
            ctrl: true,
            alt: true,
            shift: false,
            meta: false,
        };

        const NO_MODS: HotkeyModifiers = HotkeyModifiers {
            ctrl: false,
            alt: false,
            shift: false,
            meta: false,
        };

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
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
                t0,
            );
            assert!(first.suppress);
            assert!(first.send_win_mask);
            assert_eq!(first.emit, Some(HotkeyEventKind::TogglePanelPressed));

            let repeat = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
                t0 + Duration::from_millis(120),
            );
            assert!(repeat.suppress);
            assert!(!repeat.send_win_mask);
            assert_eq!(repeat.emit, None);

            let recovered = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
                t0 + Duration::from_secs(4),
            );
            assert!(recovered.suppress);
            assert_eq!(recovered.emit, Some(HotkeyEventKind::TogglePanelPressed));

            let up = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: false,
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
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
            let win_l = runtime.process(RawKeyInput {
                vk: VK_L_CODE,
                is_key_down: true,
                is_injected_self: false,
                physical_mods: WIN_ONLY,
            });
            assert!(!win_l.suppress);
            assert_eq!(win_l.emit, None);

            let mut capture = CaptureDecisionEngine::new();
            let cad = capture.process(RawKeyInput {
                vk: VK_DELETE,
                is_key_down: true,
                is_injected_self: false,
                physical_mods: CTRL_ALT,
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
                    vk: VK_ESCAPE,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: NO_MODS,
                },
                t0,
            );
            assert!(esc.suppress);
            assert_eq!(esc.event, Some(CapturedHotkeyEvent::Cancelled));

            let bare_v = capture.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: NO_MODS,
                },
                t0 + Duration::from_millis(10),
            );
            assert!(bare_v.suppress);
            assert_eq!(bare_v.event, Some(CapturedHotkeyEvent::MissingModifier));

            let bare_f8 = capture.process_at(
                RawKeyInput {
                    vk: 0x77,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: NO_MODS,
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
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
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
        fn power_resume_event_classifier_and_latch_reset_prevent_stuck_hotkeys() {
            assert!(is_power_resume_event(
                WM_POWERBROADCAST_MSG,
                PBT_APMRESUMEAUTOMATIC_PARAM
            ));
            assert!(is_power_resume_event(
                WM_POWERBROADCAST_MSG,
                PBT_APMRESUMESUSPEND_PARAM
            ));
            assert!(!is_power_resume_event(WM_POWERBROADCAST_MSG, 0x0004));
            assert!(!is_power_resume_event(0x0001, PBT_APMRESUMEAUTOMATIC_PARAM));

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
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
                t0,
            );
            assert_eq!(first.emit, Some(HotkeyEventKind::TogglePanelPressed));

            let blocked = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
                t0 + Duration::from_millis(50),
            );
            assert_eq!(blocked.emit, None);

            engine.reset_latched_state();
            let after_resume = engine.process_at(
                RawKeyInput {
                    vk: 0x56,
                    is_key_down: true,
                    is_injected_self: false,
                    physical_mods: WIN_ONLY,
                },
                t0 + Duration::from_millis(60),
            );
            assert!(after_resume.suppress);
            assert_eq!(after_resume.emit, Some(HotkeyEventKind::TogglePanelPressed));
        }
    }
}

#[cfg(target_os = "windows")]
mod win_hotkey {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, SyncSender};

    use cbx_model::{HotkeyEventKind, PlatformError};
    use cbx_platform_shared::{
        CapturedHotkeyEvent, GlobalHotkeyDispatchSlot, HotkeyCaptureSubscription,
        HotkeyRegistrationIssueCallback, HotkeySlotSpecs, HotkeySubscription, PlannedHookBinding,
        plan_and_register_hotkey_slots,
    };
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

    use super::hook_engine::{CaptureDecisionEngine, HookDecisionEngine};
    use crate::ffi::kbd_hook::{
        LowLevelHookAction, LowLevelKeyHandler, LowLevelKeyboardHook, PowerAwareMessagePump,
        PowerResumePumpState, RawKeyInput,
    };

    static DISPATCH_SLOT: GlobalHotkeyDispatchSlot = GlobalHotkeyDispatchSlot::new();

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
            let dec = self.engine.process(input);
            if let Some(ev) = dec.emit {
                let _ = self.tx.try_send(ev);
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
        _hook: LowLevelKeyboardHook,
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
            Ok(Self { _hook: hook, rx })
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

    struct WinHotkeySubscription {
        _pump: PowerAwareMessagePump,
        toggle_id: u32,
        compact_id: u32,
        pause_id: u32,
        hook: Option<WinHotkeyHook>,
        owns_dispatch: AtomicBool,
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
    }

    impl HotkeySubscription for WinHotkeySubscription {
        fn poll_event(&self) -> Option<HotkeyEventKind> {
            if self.try_claim_dispatch() {
                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    if ev.state != HotKeyState::Pressed {
                        continue;
                    }
                    if ev.id == self.toggle_id {
                        return Some(HotkeyEventKind::TogglePanelPressed);
                    }
                    if ev.id == self.compact_id {
                        return Some(HotkeyEventKind::ToggleCompactPressed);
                    }
                    if ev.id == self.pause_id {
                        return Some(HotkeyEventKind::TogglePausePressed);
                    }
                }
            }
            self.hook.as_ref().and_then(WinHotkeyHook::try_recv)
        }

        fn is_system_hook_active(&self) -> bool {
            self.hook.is_some()
        }
    }

    impl Drop for WinHotkeySubscription {
        fn drop(&mut self) {
            self.hook = None;
            if self.owns_dispatch.swap(false, Ordering::AcqRel) {
                DISPATCH_SLOT.release_dispatcher();
            }
        }
    }

    struct HotkeyPumpMeta {
        toggle_id: u32,
        compact_id: u32,
        pause_id: u32,
        hook_bindings: Vec<PlannedHookBinding>,
    }

    pub(super) fn register_hotkeys(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        let toggle_owned = toggle_spec.to_owned();
        let compact_owned = compact_spec.to_owned();
        let pause_owned = pause_spec.to_owned();

        let (pump, meta) = PowerAwareMessagePump::start("clipboardx-hotkey-pump", move || {
            let manager = GlobalHotKeyManager::new().map_err(|err| {
                PlatformError::Hotkey(format!("init hotkey manager failed: {err}"))
            })?;
            let plan = plan_and_register_hotkey_slots(
                HotkeySlotSpecs {
                    toggle: &toggle_owned,
                    compact: &compact_owned,
                    pause: &pause_owned,
                },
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
                toggle_id: plan.toggle_id,
                compact_id: plan.compact_id,
                pause_id: plan.pause_id,
                hook_bindings: plan.hook_bindings,
            };
            Ok((state, meta))
        })?;

        let mut sub = WinHotkeySubscription {
            _pump: pump,
            toggle_id: meta.toggle_id,
            compact_id: meta.compact_id,
            pause_id: meta.pause_id,
            hook: None,
            owns_dispatch: AtomicBool::new(false),
        };
        if !meta.hook_bindings.is_empty() {
            sub.hook = Some(WinHotkeyHook::start(meta.hook_bindings)?);
        }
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

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        win_hotkey::register_hotkeys(
            toggle_spec,
            compact_spec,
            pause_spec,
            required_slot,
            on_issue,
        )
    }

    fn start_hotkey_capture(
        &self,
    ) -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        win_hotkey::start_hotkey_capture()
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

    fn register_hotkeys(
        &self,
        _toggle_spec: &str,
        _compact_spec: &str,
        _pause_spec: &str,
        _required_slot: Option<HotkeyEventKind>,
        _on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows input backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn start_hotkey_capture(
        &self,
    ) -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        Ok(None)
    }
}
