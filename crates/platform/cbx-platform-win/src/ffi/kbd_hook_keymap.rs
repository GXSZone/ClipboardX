//! Virtual-key constants and pure key-label mapping tables for the Windows low-level keyboard hook:
//! modifier detection, canonical hotkey formatting and VK-to-panel-key translation.
//!
//! Moved verbatim from `ffi/kbd_hook.rs`; behavior is unchanged.

use cbx_platform_shared::HotkeyModifiers;

pub(crate) const VK_BACK_U32: u32 = 0x08;
pub(crate) const VK_TAB_U32: u32 = 0x09;
pub(crate) const VK_RETURN_U32: u32 = 0x0D;
pub(crate) const VK_SHIFT_U32: u32 = 0x10;
pub(crate) const VK_CONTROL_U32: u32 = 0x11;
pub(crate) const VK_MENU_U32: u32 = 0x12;
pub(crate) const VK_CAPITAL_U32: u32 = 0x14;
pub(crate) const VK_ESCAPE_U32: u32 = 0x1B;
pub(crate) const VK_SPACE_U32: u32 = 0x20;
pub(crate) const VK_PRIOR_U32: u32 = 0x21;
pub(crate) const VK_NEXT_U32: u32 = 0x22;
pub(crate) const VK_END_U32: u32 = 0x23;
pub(crate) const VK_HOME_U32: u32 = 0x24;
pub(crate) const VK_LEFT_U32: u32 = 0x25;
pub(crate) const VK_UP_U32: u32 = 0x26;
pub(crate) const VK_RIGHT_U32: u32 = 0x27;
pub(crate) const VK_DOWN_U32: u32 = 0x28;
pub(crate) const VK_INSERT_U32: u32 = 0x2D;
pub(crate) const VK_DELETE_U32: u32 = 0x2E;
pub(crate) const VK_LWIN_U32: u32 = 0x5B;
pub(crate) const VK_RWIN_U32: u32 = 0x5C;
pub(crate) const VK_F1_U32: u32 = 0x70;
pub(crate) const VK_F12_U32: u32 = 0x7B;
pub(crate) const VK_LSHIFT_U32: u32 = 0xA0;
pub(crate) const VK_RSHIFT_U32: u32 = 0xA1;
pub(crate) const VK_LCONTROL_U32: u32 = 0xA2;
pub(crate) const VK_RCONTROL_U32: u32 = 0xA3;
pub(crate) const VK_LMENU_U32: u32 = 0xA4;
pub(crate) const VK_RMENU_U32: u32 = 0xA5;
pub(crate) const VK_OEM_1_U32: u32 = 0xBA;
pub(crate) const VK_OEM_PLUS_U32: u32 = 0xBB;
pub(crate) const VK_OEM_COMMA_U32: u32 = 0xBC;
pub(crate) const VK_OEM_MINUS_U32: u32 = 0xBD;
pub(crate) const VK_OEM_PERIOD_U32: u32 = 0xBE;
pub(crate) const VK_OEM_2_U32: u32 = 0xBF;
pub(crate) const VK_OEM_3_U32: u32 = 0xC0;
pub(crate) const VK_OEM_4_U32: u32 = 0xDB;
pub(crate) const VK_OEM_5_U32: u32 = 0xDC;
pub(crate) const VK_OEM_6_U32: u32 = 0xDD;
pub(crate) const VK_OEM_7_U32: u32 = 0xDE;

pub(crate) const fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT_U32
            | VK_CONTROL_U32
            | VK_MENU_U32
            | VK_CAPITAL_U32
            | VK_LWIN_U32
            | VK_RWIN_U32
            | VK_LSHIFT_U32
            | VK_RSHIFT_U32
            | VK_LCONTROL_U32
            | VK_RCONTROL_U32
            | VK_LMENU_U32
            | VK_RMENU_U32
    )
}

pub(crate) fn format_canonical_hotkey(mods: HotkeyModifiers, canonical_key: &str) -> String {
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

pub(crate) fn vk_to_canonical_key(vk: u32) -> Option<&'static str> {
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
        VK_SPACE_U32 => Some("Space"),
        VK_TAB_U32 => Some("Tab"),
        VK_RETURN_U32 => Some("Enter"),
        VK_BACK_U32 => Some("Backspace"),
        VK_INSERT_U32 => Some("Insert"),
        VK_DELETE_U32 => Some("Delete"),
        VK_HOME_U32 => Some("Home"),
        VK_END_U32 => Some("End"),
        VK_PRIOR_U32 => Some("PageUp"),
        VK_NEXT_U32 => Some("PageDown"),
        VK_UP_U32 => Some("Up"),
        VK_DOWN_U32 => Some("Down"),
        VK_LEFT_U32 => Some("Left"),
        VK_RIGHT_U32 => Some("Right"),
        VK_OEM_5_U32 => Some("\\"),
        VK_OEM_3_U32 => Some("`"),
        VK_OEM_MINUS_U32 => Some("-"),
        VK_OEM_PLUS_U32 => Some("="),
        VK_OEM_4_U32 => Some("["),
        VK_OEM_6_U32 => Some("]"),
        VK_OEM_1_U32 => Some(";"),
        VK_OEM_7_U32 => Some("'"),
        VK_OEM_COMMA_U32 => Some(","),
        VK_OEM_PERIOD_U32 => Some("."),
        VK_OEM_2_U32 => Some("/"),
        _ => None,
    }
}

pub(crate) fn vk_to_panel_key(vk: u32) -> Option<&'static str> {
    if vk == VK_ESCAPE_U32 {
        Some("Escape")
    } else {
        vk_to_canonical_key(vk)
    }
}

/// Maps a US-layout printable character emitted by passive type-to-search back to its Win32
/// virtual key and whether Shift must be synthesized with it.
pub(crate) const fn panel_search_char_to_vk_shift(ch: char) -> Option<(u32, bool)> {
    let code = ch as u32;
    match ch {
        'a'..='z' => Some((0x41 + (code - 'a' as u32), false)),
        'A'..='Z' => Some((0x41 + (code - 'A' as u32), true)),
        '0'..='9' => Some((0x30 + (code - '0' as u32), false)),
        '!' => Some((0x31, true)),
        '@' => Some((0x32, true)),
        '#' => Some((0x33, true)),
        '$' => Some((0x34, true)),
        '%' => Some((0x35, true)),
        '^' => Some((0x36, true)),
        '&' => Some((0x37, true)),
        '*' => Some((0x38, true)),
        '(' => Some((0x39, true)),
        ')' => Some((0x30, true)),
        '-' => Some((VK_OEM_MINUS_U32, false)),
        '_' => Some((VK_OEM_MINUS_U32, true)),
        '=' => Some((VK_OEM_PLUS_U32, false)),
        '+' => Some((VK_OEM_PLUS_U32, true)),
        '[' => Some((VK_OEM_4_U32, false)),
        '{' => Some((VK_OEM_4_U32, true)),
        ']' => Some((VK_OEM_6_U32, false)),
        '}' => Some((VK_OEM_6_U32, true)),
        '\\' => Some((VK_OEM_5_U32, false)),
        '|' => Some((VK_OEM_5_U32, true)),
        ';' => Some((VK_OEM_1_U32, false)),
        ':' => Some((VK_OEM_1_U32, true)),
        '\'' => Some((VK_OEM_7_U32, false)),
        '"' => Some((VK_OEM_7_U32, true)),
        ',' => Some((VK_OEM_COMMA_U32, false)),
        '<' => Some((VK_OEM_COMMA_U32, true)),
        '.' => Some((VK_OEM_PERIOD_U32, false)),
        '>' => Some((VK_OEM_PERIOD_U32, true)),
        '/' => Some((VK_OEM_2_U32, false)),
        '?' => Some((VK_OEM_2_U32, true)),
        '`' => Some((VK_OEM_3_U32, false)),
        '~' => Some((VK_OEM_3_U32, true)),
        _ => None,
    }
}
