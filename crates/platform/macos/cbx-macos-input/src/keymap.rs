//! macOS Carbon virtual keycode (`kVK_*`) and `global-hotkey` keycode mapping helpers.

#[cfg(target_os = "macos")]
use global_hotkey::hotkey::Code;

/// Carbon virtual keycode for ANSI `'V'` (`kVK_ANSI_V`).
pub const MACOS_VK_ANSI_V: u16 = 0x09;
/// Carbon virtual keycode for Return (`kVK_Return`).
pub const MACOS_VK_RETURN: u16 = 0x24;
/// Carbon virtual keycode for Tab (`kVK_Tab`).
pub const MACOS_VK_TAB: u16 = 0x30;
/// Carbon virtual keycode for Space (`kVK_Space`).
pub const MACOS_VK_SPACE: u16 = 0x31;
/// Carbon virtual keycode for Escape (`kVK_Escape`).
pub const MACOS_VK_ESCAPE: u16 = 0x35;

/// Maps a normalized lowercase key name to its macOS Carbon virtual keycode (`kVK_*`).
pub fn map_key_to_macos_vk(key: &str) -> Option<u16> {
    match key.trim().to_ascii_lowercase().as_str() {
        "a" | "keya" => Some(0x00),
        "s" | "keys" => Some(0x01),
        "d" | "keyd" => Some(0x02),
        "f" | "keyf" => Some(0x03),
        "h" | "keyh" => Some(0x04),
        "g" | "keyg" => Some(0x05),
        "z" | "keyz" => Some(0x06),
        "x" | "keyx" => Some(0x07),
        "c" | "keyc" => Some(0x08),
        "v" | "keyv" => Some(MACOS_VK_ANSI_V),
        "b" | "keyb" => Some(0x0B),
        "q" | "keyq" => Some(0x0C),
        "w" | "keyw" => Some(0x0D),
        "e" | "keye" => Some(0x0E),
        "r" | "keyr" => Some(0x0F),
        "y" | "keyy" => Some(0x10),
        "t" | "keyt" => Some(0x11),
        "1" | "digit1" => Some(0x12),
        "2" | "digit2" => Some(0x13),
        "3" | "digit3" => Some(0x14),
        "4" | "digit4" => Some(0x15),
        "6" | "digit6" => Some(0x16),
        "5" | "digit5" => Some(0x17),
        "=" | "equal" => Some(0x18),
        "9" | "digit9" => Some(0x19),
        "7" | "digit7" => Some(0x1A),
        "-" | "minus" => Some(0x1B),
        "8" | "digit8" => Some(0x1C),
        "0" | "digit0" => Some(0x1D),
        "]" | "bracketright" => Some(0x1E),
        "o" | "keyo" => Some(0x1F),
        "u" | "keyu" => Some(0x20),
        "[" | "bracketleft" => Some(0x21),
        "i" | "keyi" => Some(0x22),
        "p" | "keyp" => Some(0x23),
        "enter" | "return" => Some(MACOS_VK_RETURN),
        "l" | "keyl" => Some(0x25),
        "j" | "keyj" => Some(0x26),
        "'" | "quote" => Some(0x27),
        "k" | "keyk" => Some(0x28),
        ";" | "semicolon" => Some(0x29),
        "\\" | "backslash" => Some(0x2A),
        "," | "comma" => Some(0x2B),
        "/" | "slash" => Some(0x2C),
        "n" | "keyn" => Some(0x2D),
        "m" | "keym" => Some(0x2E),
        "." | "period" => Some(0x2F),
        "tab" => Some(MACOS_VK_TAB),
        "space" => Some(MACOS_VK_SPACE),
        "`" | "backquote" => Some(0x32),
        "backspace" => Some(0x33),
        "esc" | "escape" => Some(MACOS_VK_ESCAPE),
        "f5" => Some(0x60),
        "f6" => Some(0x61),
        "f7" => Some(0x62),
        "f3" => Some(0x63),
        "f8" => Some(0x64),
        "f9" => Some(0x65),
        "f11" => Some(0x67),
        "f10" => Some(0x6D),
        "f12" => Some(0x6F),
        "home" => Some(0x73),
        "pageup" => Some(0x74),
        "delete" => Some(0x75),
        "f4" => Some(0x76),
        "end" => Some(0x77),
        "f2" => Some(0x78),
        "pagedown" => Some(0x79),
        "f1" => Some(0x7A),
        "left" | "arrowleft" => Some(0x7B),
        "right" | "arrowright" => Some(0x7C),
        "down" | "arrowdown" => Some(0x7D),
        "up" | "arrowup" => Some(0x7E),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
pub fn map_key_to_code(key: &str) -> Option<Code> {
    match key.trim().to_ascii_lowercase().as_str() {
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
        "space" => Some(Code::Space),
        "tab" => Some(Code::Tab),
        "enter" | "return" => Some(Code::Enter),
        "esc" | "escape" => Some(Code::Escape),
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
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_common_macos_virtual_keycodes() {
        assert_eq!(map_key_to_macos_vk("v"), Some(MACOS_VK_ANSI_V));
        assert_eq!(map_key_to_macos_vk("tab"), Some(MACOS_VK_TAB));
        assert_eq!(map_key_to_macos_vk("enter"), Some(MACOS_VK_RETURN));
        assert_eq!(map_key_to_macos_vk("\\"), Some(0x2A));
        assert_eq!(map_key_to_macos_vk("f8"), Some(0x64));
        assert_eq!(map_key_to_macos_vk("unknown"), None);
    }
}
