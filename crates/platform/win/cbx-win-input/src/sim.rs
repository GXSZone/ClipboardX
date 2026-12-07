//! Windows physical keyboard/mouse state queries via `GetAsyncKeyState` and atomic `SendInput`
//! paste/keystroke synthesis.

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_input::{PasteShortcut, parse_hotkey_spec, split_hotkey_spec, windows_vk_for_key};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON, VK_MENU,
    VK_RBUTTON, VK_RETURN, VK_RWIN, VK_SHIFT, VK_TAB, VK_V,
};

pub(crate) fn is_vk_down(vk: i32) -> bool {
    // SAFETY: `GetAsyncKeyState` is a read-only Win32 query inspecting the MSB down bit.
    let state = unsafe { GetAsyncKeyState(vk) };
    (state as u16 & 0x8000) != 0
}

pub(crate) fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool {
    is_modifier_held_with(hotkey_spec, is_vk_down)
}

pub(crate) fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool {
    is_main_key_held_with(hotkey_spec, is_vk_down)
}

pub(crate) fn is_left_mouse_button_down() -> bool {
    is_vk_down(i32::from(VK_LBUTTON.0))
}

pub(crate) fn is_any_mouse_button_down() -> bool {
    is_vk_down(i32::from(VK_LBUTTON.0))
        || is_vk_down(i32::from(VK_RBUTTON.0))
        || is_vk_down(i32::from(VK_MBUTTON.0))
}

pub(crate) fn are_any_modifiers_held() -> bool {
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

pub(crate) fn send_native_paste_chord(shortcut: PasteShortcut) -> Result<(), PlatformError> {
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

pub(crate) fn send_native_key_tap(key: SimulatedKey) -> Result<(), PlatformError> {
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
