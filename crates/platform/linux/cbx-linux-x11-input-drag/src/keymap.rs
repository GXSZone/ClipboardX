//! Pure X11 KeySym / keymap lookup tables, paste sequence planning, and hotkey code mapping.

use cbx_plat_input::PasteShortcut;

/// Standard evdev X11 keycode (`KEY_V (47) + 8 = 55`) used when a non-Latin XKB layout
/// causes `XKeysymToKeycode(dpy, XK_v)` to return `0`.
pub const EVDEV_FALLBACK_V_KEYCODE: u8 = 55;

pub const XK_SHIFT_L: u64 = 0xFFE1;
pub const XK_SHIFT_R: u64 = 0xFFE2;
pub const XK_CONTROL_L: u64 = 0xFFE3;
pub const XK_CONTROL_R: u64 = 0xFFE4;
pub const XK_ALT_L: u64 = 0xFFE9;
pub const XK_ALT_R: u64 = 0xFFEA;
pub const XK_SUPER_L: u64 = 0xFFEB;
pub const XK_SUPER_R: u64 = 0xFFEC;
pub const XK_TAB: u64 = 0xFF09;
pub const XK_RETURN: u64 = 0xFF0D;
pub const XK_ESCAPE: u64 = 0xFF1B;
pub const XK_V: u64 = 0x0076;

/// Resolves the X11 hardware keycode for physical `'v'`, falling back to
/// [`EVDEV_FALLBACK_V_KEYCODE`] (`55`) when `XKeysymToKeycode` reports `0`.
pub const fn resolve_v_keycode(mapped: u8) -> u8 {
    if mapped != 0 {
        mapped
    } else {
        EVDEV_FALLBACK_V_KEYCODE
    }
}

/// Checks whether `keycode` is currently pressed in a 32-byte `XQueryKeymap` bit vector.
pub const fn x11_keymap_has_keycode(keymap: &[u8; 32], keycode: u8) -> bool {
    if keycode == 0 {
        return false;
    }
    let byte_idx = (keycode / 8) as usize;
    let bit_mask = 1u8 << (keycode % 8);
    (keymap[byte_idx] & bit_mask) != 0
}

/// Plans the ordered `(keycode, is_press)` XTest sequence for a paste chord, releasing
/// modifiers in strict reverse (LIFO) order so modifiers never remain stuck.
pub fn plan_x11_paste_sequence(
    shortcut: PasteShortcut,
    ctrl_kc: u8,
    shift_kc: Option<u8>,
    v_kc: u8,
) -> Vec<(u8, bool)> {
    match (shortcut, shift_kc) {
        (PasteShortcut::CtrlShiftV, Some(shift)) => vec![
            (ctrl_kc, true),
            (shift, true),
            (v_kc, true),
            (v_kc, false),
            (shift, false),
            (ctrl_kc, false),
        ],
        _ => vec![
            (ctrl_kc, true),
            (v_kc, true),
            (v_kc, false),
            (ctrl_kc, false),
        ],
    }
}

/// Maps a normalized lower-case hotkey main-key token into its X11 KeySym (`XK_*`).
pub fn x11_keysym_for_main_key(token: &str) -> Option<u64> {
    match token.trim().to_ascii_lowercase().as_str() {
        "a" | "keya" => Some(0x0061),
        "b" | "keyb" => Some(0x0062),
        "c" | "keyc" => Some(0x0063),
        "d" | "keyd" => Some(0x0064),
        "e" | "keye" => Some(0x0065),
        "f" | "keyf" => Some(0x0066),
        "g" | "keyg" => Some(0x0067),
        "h" | "keyh" => Some(0x0068),
        "i" | "keyi" => Some(0x0069),
        "j" | "keyj" => Some(0x006A),
        "k" | "keyk" => Some(0x006B),
        "l" | "keyl" => Some(0x006C),
        "m" | "keym" => Some(0x006D),
        "n" | "keyn" => Some(0x006E),
        "o" | "keyo" => Some(0x006F),
        "p" | "keyp" => Some(0x0070),
        "q" | "keyq" => Some(0x0071),
        "r" | "keyr" => Some(0x0072),
        "s" | "keys" => Some(0x0073),
        "t" | "keyt" => Some(0x0074),
        "u" | "keyu" => Some(0x0075),
        "v" | "keyv" => Some(XK_V),
        "w" | "keyw" => Some(0x0077),
        "x" | "keyx" => Some(0x0078),
        "y" | "keyy" => Some(0x0079),
        "z" | "keyz" => Some(0x007A),
        "0" | "digit0" => Some(0x0030),
        "1" | "digit1" => Some(0x0031),
        "2" | "digit2" => Some(0x0032),
        "3" | "digit3" => Some(0x0033),
        "4" | "digit4" => Some(0x0034),
        "5" | "digit5" => Some(0x0035),
        "6" | "digit6" => Some(0x0036),
        "7" | "digit7" => Some(0x0037),
        "8" | "digit8" => Some(0x0038),
        "9" | "digit9" => Some(0x0039),
        "space" => Some(0x0020),
        "-" | "minus" => Some(0x002D),
        "=" | "equal" => Some(0x003D),
        "[" | "bracketleft" => Some(0x005B),
        "]" | "bracketright" => Some(0x005D),
        "\\" | "backslash" => Some(0x005C),
        ";" | "semicolon" => Some(0x003B),
        "'" | "quote" => Some(0x0027),
        "`" | "backquote" => Some(0x0060),
        "," | "comma" => Some(0x002C),
        "." | "period" => Some(0x002E),
        "/" | "slash" => Some(0x002F),
        "backspace" => Some(0xFF08),
        "tab" => Some(XK_TAB),
        "enter" | "return" => Some(XK_RETURN),
        "esc" | "escape" => Some(XK_ESCAPE),
        "home" => Some(0xFF50),
        "left" | "arrowleft" => Some(0xFF51),
        "up" | "arrowup" => Some(0xFF52),
        "right" | "arrowright" => Some(0xFF53),
        "down" | "arrowdown" => Some(0xFF54),
        "pageup" => Some(0xFF55),
        "pagedown" => Some(0xFF56),
        "end" => Some(0xFF57),
        "insert" => Some(0xFF63),
        "delete" => Some(0xFFFF),
        "f1" => Some(0xFFBE),
        "f2" => Some(0xFFBF),
        "f3" => Some(0xFFC0),
        "f4" => Some(0xFFC1),
        "f5" => Some(0xFFC2),
        "f6" => Some(0xFFC3),
        "f7" => Some(0xFFC4),
        "f8" => Some(0xFFC5),
        "f9" => Some(0xFFC6),
        "f10" => Some(0xFFC7),
        "f11" => Some(0xFFC8),
        "f12" => Some(0xFFC9),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
pub fn global_code_for_main_key(token: &str) -> Option<global_hotkey::hotkey::Code> {
    use global_hotkey::hotkey::Code;
    match token.trim().to_ascii_lowercase().as_str() {
        "a" | "keya" => Some(Code::KeyA),
        "b" | "keyb" => Some(Code::KeyB),
        "c" | "keyc" => Some(Code::KeyC),
        "d" | "keyd" => Some(Code::KeyD),
        "e" | "keye" => Some(Code::KeyE),
        "f" | "keyf" => Some(Code::KeyF),
        "g" | "keyg" => Some(Code::KeyG),
        "h" | "keyh" => Some(Code::KeyH),
        "i" | "keyi" => Some(Code::KeyI),
        "j" | "keyj" => Some(Code::KeyJ),
        "k" | "keyk" => Some(Code::KeyK),
        "l" | "keyl" => Some(Code::KeyL),
        "m" | "keym" => Some(Code::KeyM),
        "n" | "keyn" => Some(Code::KeyN),
        "o" | "keyo" => Some(Code::KeyO),
        "p" | "keyp" => Some(Code::KeyP),
        "q" | "keyq" => Some(Code::KeyQ),
        "r" | "keyr" => Some(Code::KeyR),
        "s" | "keys" => Some(Code::KeyS),
        "t" | "keyt" => Some(Code::KeyT),
        "u" | "keyu" => Some(Code::KeyU),
        "v" | "keyv" => Some(Code::KeyV),
        "w" | "keyw" => Some(Code::KeyW),
        "x" | "keyx" => Some(Code::KeyX),
        "y" | "keyy" => Some(Code::KeyY),
        "z" | "keyz" => Some(Code::KeyZ),
        "0" | "digit0" => Some(Code::Digit0),
        "1" | "digit1" => Some(Code::Digit1),
        "2" | "digit2" => Some(Code::Digit2),
        "3" | "digit3" => Some(Code::Digit3),
        "4" | "digit4" => Some(Code::Digit4),
        "5" | "digit5" => Some(Code::Digit5),
        "6" | "digit6" => Some(Code::Digit6),
        "7" | "digit7" => Some(Code::Digit7),
        "8" | "digit8" => Some(Code::Digit8),
        "9" | "digit9" => Some(Code::Digit9),
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "space" => Some(Code::Space),
        "tab" => Some(Code::Tab),
        "enter" | "return" => Some(Code::Enter),
        "backspace" => Some(Code::Backspace),
        "insert" => Some(Code::Insert),
        "delete" => Some(Code::Delete),
        "home" => Some(Code::Home),
        "end" => Some(Code::End),
        "pageup" => Some(Code::PageUp),
        "pagedown" => Some(Code::PageDown),
        "up" | "arrowup" => Some(Code::ArrowUp),
        "down" | "arrowdown" => Some(Code::ArrowDown),
        "left" | "arrowleft" => Some(Code::ArrowLeft),
        "right" | "arrowright" => Some(Code::ArrowRight),
        "\\" | "backslash" => Some(Code::Backslash),
        "`" | "backquote" => Some(Code::Backquote),
        "-" | "minus" => Some(Code::Minus),
        "=" | "equal" => Some(Code::Equal),
        "[" | "bracketleft" => Some(Code::BracketLeft),
        "]" | "bracketright" => Some(Code::BracketRight),
        ";" | "semicolon" => Some(Code::Semicolon),
        "'" | "quote" => Some(Code::Quote),
        "," | "comma" => Some(Code::Comma),
        "." | "period" => Some(Code::Period),
        "/" | "slash" => Some(Code::Slash),
        _ => None,
    }
}
