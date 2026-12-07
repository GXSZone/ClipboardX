//! Zero-dependency hotkey specification parsing, cross-platform keycode tables (Win32 VK /
//! macOS Carbon `kVK_*` / X11 `XK_*`), X11 keymap bit operations, and terminal paste routing.

use cbx_model::OsKind;

/// Paste key chord chosen for the active foreground application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PasteShortcut {
    /// Standard OS paste chord (`Ctrl+V` on Windows/Linux, `Cmd+V` on macOS).
    PrimaryV,
    /// Terminal emulator paste chord (`Ctrl+Shift+V` on Windows/Linux).
    CtrlShiftV,
}

const CTRL_SHIFT_V_TERMINAL_APPS: &[&str] = &[
    "alacritty",
    "kitty",
    "wezterm",
    "wezterm-gui",
    "konsole",
    "gnome-terminal",
    "gnome-terminal-server",
    "foot",
    "footclient",
    "ghostty",
    "tilix",
    "terminator",
    "xfce4-terminal",
    "urxvt",
    "rxvt",
    "rxvt-unicode",
    "xterm",
    "st",
    "mintty",
    "sakura",
    "guake",
    "tilda",
    "yakuake",
    "lxterminal",
    "mate-terminal",
    "qterminal",
    "roxterm",
    "hyper",
    "tabby",
    "rio",
    "contour",
];

fn normalize_app_identifier(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"');
    let leaf = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .trim()
        .to_ascii_lowercase();
    for suffix in [".exe", ".bin", ".appimage"] {
        if let Some(stem) = leaf.strip_suffix(suffix) {
            return stem.to_owned();
        }
    }
    leaf
}

/// Selects the native paste shortcut for `app_name` on the given operating system.
pub fn preferred_paste_shortcut_for_app(os: OsKind, app_name: &str) -> PasteShortcut {
    if os.is_macos() {
        return PasteShortcut::PrimaryV;
    }
    let normalized = normalize_app_identifier(app_name);
    if normalized.is_empty() {
        return PasteShortcut::PrimaryV;
    }
    let matches_direct = CTRL_SHIFT_V_TERMINAL_APPS.contains(&normalized.as_str());
    let matches_rdns_tail = normalized
        .rsplit('.')
        .next()
        .is_some_and(|tail| CTRL_SHIFT_V_TERMINAL_APPS.contains(&tail));
    if matches_direct || matches_rdns_tail {
        PasteShortcut::CtrlShiftV
    } else {
        PasteShortcut::PrimaryV
    }
}

/// Common macOS Carbon virtual keycode constants (`kVK_*`).
pub const MACOS_VK_ANSI_V: u16 = 0x09;
pub const MACOS_VK_RETURN: u16 = 0x24;
pub const MACOS_VK_TAB: u16 = 0x30;
pub const MACOS_VK_SPACE: u16 = 0x31;
pub const MACOS_VK_ESCAPE: u16 = 0x35;

/// Common X11 modifier KeySym constants (`XK_*`).
pub const XK_SHIFT_L: u64 = 0xFFE1;
pub const XK_SHIFT_R: u64 = 0xFFE2;
pub const XK_CONTROL_L: u64 = 0xFFE3;
pub const XK_CONTROL_R: u64 = 0xFFE4;
pub const XK_ALT_L: u64 = 0xFFE9;
pub const XK_ALT_R: u64 = 0xFFEA;
pub const XK_SUPER_L: u64 = 0xFFEB;
pub const XK_SUPER_R: u64 = 0xFFEC;

/// Modifier bit-set extracted from a human-readable hotkey specification.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

impl HotkeyModifiers {
    pub const fn is_empty(self) -> bool {
        !self.ctrl && !self.alt && !self.shift && !self.meta
    }

    pub const fn has_primary(self) -> bool {
        self.ctrl || self.alt || self.meta
    }
}

/// Platform-neutral canonical main key codes supported by ClipboardX global hotkeys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CanonicalKey {
    KeyA,
    KeyB,
    KeyC,
    KeyD,
    KeyE,
    KeyF,
    KeyG,
    KeyH,
    KeyI,
    KeyJ,
    KeyK,
    KeyL,
    KeyM,
    KeyN,
    KeyO,
    KeyP,
    KeyQ,
    KeyR,
    KeyS,
    KeyT,
    KeyU,
    KeyV,
    KeyW,
    KeyX,
    KeyY,
    KeyZ,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    Space,
    Tab,
    Enter,
    Backspace,
    Escape,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Backslash,
    Backquote,
    Minus,
    Equal,
    BracketLeft,
    BracketRight,
    Semicolon,
    Quote,
    Comma,
    Period,
    Slash,
}

impl CanonicalKey {
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_uppercase().as_str() {
            "A" | "KEYA" => Some(Self::KeyA),
            "B" | "KEYB" => Some(Self::KeyB),
            "C" | "KEYC" => Some(Self::KeyC),
            "D" | "KEYD" => Some(Self::KeyD),
            "E" | "KEYE" => Some(Self::KeyE),
            "F" | "KEYF" => Some(Self::KeyF),
            "G" | "KEYG" => Some(Self::KeyG),
            "H" | "KEYH" => Some(Self::KeyH),
            "I" | "KEYI" => Some(Self::KeyI),
            "J" | "KEYJ" => Some(Self::KeyJ),
            "K" | "KEYK" => Some(Self::KeyK),
            "L" | "KEYL" => Some(Self::KeyL),
            "M" | "KEYM" => Some(Self::KeyM),
            "N" | "KEYN" => Some(Self::KeyN),
            "O" | "KEYO" => Some(Self::KeyO),
            "P" | "KEYP" => Some(Self::KeyP),
            "Q" | "KEYQ" => Some(Self::KeyQ),
            "R" | "KEYR" => Some(Self::KeyR),
            "S" | "KEYS" => Some(Self::KeyS),
            "T" | "KEYT" => Some(Self::KeyT),
            "U" | "KEYU" => Some(Self::KeyU),
            "V" | "KEYV" => Some(Self::KeyV),
            "W" | "KEYW" => Some(Self::KeyW),
            "X" | "KEYX" => Some(Self::KeyX),
            "Y" | "KEYY" => Some(Self::KeyY),
            "Z" | "KEYZ" => Some(Self::KeyZ),
            "0" | "DIGIT0" => Some(Self::Digit0),
            "1" | "DIGIT1" => Some(Self::Digit1),
            "2" | "DIGIT2" => Some(Self::Digit2),
            "3" | "DIGIT3" => Some(Self::Digit3),
            "4" | "DIGIT4" => Some(Self::Digit4),
            "5" | "DIGIT5" => Some(Self::Digit5),
            "6" | "DIGIT6" => Some(Self::Digit6),
            "7" | "DIGIT7" => Some(Self::Digit7),
            "8" | "DIGIT8" => Some(Self::Digit8),
            "9" | "DIGIT9" => Some(Self::Digit9),
            "F1" => Some(Self::F1),
            "F2" => Some(Self::F2),
            "F3" => Some(Self::F3),
            "F4" => Some(Self::F4),
            "F5" => Some(Self::F5),
            "F6" => Some(Self::F6),
            "F7" => Some(Self::F7),
            "F8" => Some(Self::F8),
            "F9" => Some(Self::F9),
            "F10" => Some(Self::F10),
            "F11" => Some(Self::F11),
            "F12" => Some(Self::F12),
            "SPACE" => Some(Self::Space),
            "TAB" => Some(Self::Tab),
            "ENTER" | "RETURN" => Some(Self::Enter),
            "BACKSPACE" => Some(Self::Backspace),
            "ESC" | "ESCAPE" => Some(Self::Escape),
            "INSERT" => Some(Self::Insert),
            "DELETE" => Some(Self::Delete),
            "HOME" => Some(Self::Home),
            "END" => Some(Self::End),
            "PAGEUP" => Some(Self::PageUp),
            "PAGEDOWN" => Some(Self::PageDown),
            "UP" | "ARROWUP" => Some(Self::ArrowUp),
            "DOWN" | "ARROWDOWN" => Some(Self::ArrowDown),
            "LEFT" | "ARROWLEFT" => Some(Self::ArrowLeft),
            "RIGHT" | "ARROWRIGHT" => Some(Self::ArrowRight),
            "\\" | "BACKSLASH" => Some(Self::Backslash),
            "`" | "BACKQUOTE" => Some(Self::Backquote),
            "-" | "MINUS" => Some(Self::Minus),
            "=" | "EQUAL" => Some(Self::Equal),
            "[" | "BRACKETLEFT" => Some(Self::BracketLeft),
            "]" | "BRACKETRIGHT" => Some(Self::BracketRight),
            ";" | "SEMICOLON" => Some(Self::Semicolon),
            "'" | "QUOTE" => Some(Self::Quote),
            "," | "COMMA" => Some(Self::Comma),
            "." | "PERIOD" => Some(Self::Period),
            "/" | "SLASH" => Some(Self::Slash),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ParsedHotkeySpec {
    pub modifiers: HotkeyModifiers,
    pub key: CanonicalKey,
}

pub fn split_hotkey_spec(spec: &str) -> (HotkeyModifiers, Option<&str>) {
    let mut modifiers = HotkeyModifiers::default();
    let mut main_token = None;

    for raw in spec.split('+') {
        let token = raw.trim();
        if token.is_empty() {
            continue;
        }
        match token.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" => modifiers.ctrl = true,
            "ALT" | "OPTION" => modifiers.alt = true,
            "SHIFT" => modifiers.shift = true,
            "CMD" | "COMMAND" | "META" | "SUPER" | "WIN" => modifiers.meta = true,
            _ => main_token = Some(token),
        }
    }

    (modifiers, main_token)
}

pub fn parse_hotkey_spec(spec: &str) -> Option<ParsedHotkeySpec> {
    let (modifiers, token) = split_hotkey_spec(spec);
    let key = CanonicalKey::parse(token?)?;
    Some(ParsedHotkeySpec { modifiers, key })
}

pub const fn windows_vk_for_key(key: CanonicalKey) -> u32 {
    match key {
        CanonicalKey::KeyA => 0x41,
        CanonicalKey::KeyB => 0x42,
        CanonicalKey::KeyC => 0x43,
        CanonicalKey::KeyD => 0x44,
        CanonicalKey::KeyE => 0x45,
        CanonicalKey::KeyF => 0x46,
        CanonicalKey::KeyG => 0x47,
        CanonicalKey::KeyH => 0x48,
        CanonicalKey::KeyI => 0x49,
        CanonicalKey::KeyJ => 0x4A,
        CanonicalKey::KeyK => 0x4B,
        CanonicalKey::KeyL => 0x4C,
        CanonicalKey::KeyM => 0x4D,
        CanonicalKey::KeyN => 0x4E,
        CanonicalKey::KeyO => 0x4F,
        CanonicalKey::KeyP => 0x50,
        CanonicalKey::KeyQ => 0x51,
        CanonicalKey::KeyR => 0x52,
        CanonicalKey::KeyS => 0x53,
        CanonicalKey::KeyT => 0x54,
        CanonicalKey::KeyU => 0x55,
        CanonicalKey::KeyV => 0x56,
        CanonicalKey::KeyW => 0x57,
        CanonicalKey::KeyX => 0x58,
        CanonicalKey::KeyY => 0x59,
        CanonicalKey::KeyZ => 0x5A,
        CanonicalKey::Digit0 => 0x30,
        CanonicalKey::Digit1 => 0x31,
        CanonicalKey::Digit2 => 0x32,
        CanonicalKey::Digit3 => 0x33,
        CanonicalKey::Digit4 => 0x34,
        CanonicalKey::Digit5 => 0x35,
        CanonicalKey::Digit6 => 0x36,
        CanonicalKey::Digit7 => 0x37,
        CanonicalKey::Digit8 => 0x38,
        CanonicalKey::Digit9 => 0x39,
        CanonicalKey::F1 => 0x70,
        CanonicalKey::F2 => 0x71,
        CanonicalKey::F3 => 0x72,
        CanonicalKey::F4 => 0x73,
        CanonicalKey::F5 => 0x74,
        CanonicalKey::F6 => 0x75,
        CanonicalKey::F7 => 0x76,
        CanonicalKey::F8 => 0x77,
        CanonicalKey::F9 => 0x78,
        CanonicalKey::F10 => 0x79,
        CanonicalKey::F11 => 0x7A,
        CanonicalKey::F12 => 0x7B,
        CanonicalKey::Space => 0x20,
        CanonicalKey::Tab => 0x09,
        CanonicalKey::Enter => 0x0D,
        CanonicalKey::Backspace => 0x08,
        CanonicalKey::Escape => 0x1B,
        CanonicalKey::Insert => 0x2D,
        CanonicalKey::Delete => 0x2E,
        CanonicalKey::Home => 0x24,
        CanonicalKey::End => 0x23,
        CanonicalKey::PageUp => 0x21,
        CanonicalKey::PageDown => 0x22,
        CanonicalKey::ArrowUp => 0x26,
        CanonicalKey::ArrowDown => 0x28,
        CanonicalKey::ArrowLeft => 0x25,
        CanonicalKey::ArrowRight => 0x27,
        CanonicalKey::Backslash => 0xDC,
        CanonicalKey::Backquote => 0xC0,
        CanonicalKey::Minus => 0xBD,
        CanonicalKey::Equal => 0xBB,
        CanonicalKey::BracketLeft => 0xDB,
        CanonicalKey::BracketRight => 0xDD,
        CanonicalKey::Semicolon => 0xBA,
        CanonicalKey::Quote => 0xDE,
        CanonicalKey::Comma => 0xBC,
        CanonicalKey::Period => 0xBE,
        CanonicalKey::Slash => 0xBF,
    }
}

pub const fn macos_virtual_keycode(key: CanonicalKey) -> Option<u16> {
    match key {
        CanonicalKey::KeyA => Some(0x00),
        CanonicalKey::KeyS => Some(0x01),
        CanonicalKey::KeyD => Some(0x02),
        CanonicalKey::KeyF => Some(0x03),
        CanonicalKey::KeyH => Some(0x04),
        CanonicalKey::KeyG => Some(0x05),
        CanonicalKey::KeyZ => Some(0x06),
        CanonicalKey::KeyX => Some(0x07),
        CanonicalKey::KeyC => Some(0x08),
        CanonicalKey::KeyV => Some(MACOS_VK_ANSI_V),
        CanonicalKey::KeyB => Some(0x0B),
        CanonicalKey::KeyQ => Some(0x0C),
        CanonicalKey::KeyW => Some(0x0D),
        CanonicalKey::KeyE => Some(0x0E),
        CanonicalKey::KeyR => Some(0x0F),
        CanonicalKey::KeyY => Some(0x10),
        CanonicalKey::KeyT => Some(0x11),
        CanonicalKey::Digit1 => Some(0x12),
        CanonicalKey::Digit2 => Some(0x13),
        CanonicalKey::Digit3 => Some(0x14),
        CanonicalKey::Digit4 => Some(0x15),
        CanonicalKey::Digit6 => Some(0x16),
        CanonicalKey::Digit5 => Some(0x17),
        CanonicalKey::Equal => Some(0x18),
        CanonicalKey::Digit9 => Some(0x19),
        CanonicalKey::Digit7 => Some(0x1A),
        CanonicalKey::Minus => Some(0x1B),
        CanonicalKey::Digit8 => Some(0x1C),
        CanonicalKey::Digit0 => Some(0x1D),
        CanonicalKey::BracketRight => Some(0x1E),
        CanonicalKey::KeyO => Some(0x1F),
        CanonicalKey::KeyU => Some(0x20),
        CanonicalKey::BracketLeft => Some(0x21),
        CanonicalKey::KeyI => Some(0x22),
        CanonicalKey::KeyP => Some(0x23),
        CanonicalKey::Enter => Some(MACOS_VK_RETURN),
        CanonicalKey::KeyL => Some(0x25),
        CanonicalKey::KeyJ => Some(0x26),
        CanonicalKey::Quote => Some(0x27),
        CanonicalKey::KeyK => Some(0x28),
        CanonicalKey::Semicolon => Some(0x29),
        CanonicalKey::Backslash => Some(0x2A),
        CanonicalKey::Comma => Some(0x2B),
        CanonicalKey::Slash => Some(0x2C),
        CanonicalKey::KeyN => Some(0x2D),
        CanonicalKey::KeyM => Some(0x2E),
        CanonicalKey::Period => Some(0x2F),
        CanonicalKey::Tab => Some(MACOS_VK_TAB),
        CanonicalKey::Space => Some(MACOS_VK_SPACE),
        CanonicalKey::Backquote => Some(0x32),
        CanonicalKey::Backspace => Some(0x33),
        CanonicalKey::Escape => Some(MACOS_VK_ESCAPE),
        CanonicalKey::F5 => Some(0x60),
        CanonicalKey::F6 => Some(0x61),
        CanonicalKey::F7 => Some(0x62),
        CanonicalKey::F3 => Some(0x63),
        CanonicalKey::F8 => Some(0x64),
        CanonicalKey::F9 => Some(0x65),
        CanonicalKey::F11 => Some(0x67),
        CanonicalKey::F10 => Some(0x6D),
        CanonicalKey::F12 => Some(0x6F),
        CanonicalKey::Home => Some(0x73),
        CanonicalKey::PageUp => Some(0x74),
        CanonicalKey::Delete => Some(0x75),
        CanonicalKey::F4 => Some(0x76),
        CanonicalKey::End => Some(0x77),
        CanonicalKey::F2 => Some(0x78),
        CanonicalKey::PageDown => Some(0x79),
        CanonicalKey::F1 => Some(0x7A),
        CanonicalKey::ArrowLeft => Some(0x7B),
        CanonicalKey::ArrowRight => Some(0x7C),
        CanonicalKey::ArrowDown => Some(0x7D),
        CanonicalKey::ArrowUp => Some(0x7E),
        CanonicalKey::Insert => None,
    }
}

pub const fn x11_keysym_for_key(key: CanonicalKey) -> Option<u64> {
    match key {
        CanonicalKey::KeyA => Some(0x0061),
        CanonicalKey::KeyB => Some(0x0062),
        CanonicalKey::KeyC => Some(0x0063),
        CanonicalKey::KeyD => Some(0x0064),
        CanonicalKey::KeyE => Some(0x0065),
        CanonicalKey::KeyF => Some(0x0066),
        CanonicalKey::KeyG => Some(0x0067),
        CanonicalKey::KeyH => Some(0x0068),
        CanonicalKey::KeyI => Some(0x0069),
        CanonicalKey::KeyJ => Some(0x006A),
        CanonicalKey::KeyK => Some(0x006B),
        CanonicalKey::KeyL => Some(0x006C),
        CanonicalKey::KeyM => Some(0x006D),
        CanonicalKey::KeyN => Some(0x006E),
        CanonicalKey::KeyO => Some(0x006F),
        CanonicalKey::KeyP => Some(0x0070),
        CanonicalKey::KeyQ => Some(0x0071),
        CanonicalKey::KeyR => Some(0x0072),
        CanonicalKey::KeyS => Some(0x0073),
        CanonicalKey::KeyT => Some(0x0074),
        CanonicalKey::KeyU => Some(0x0075),
        CanonicalKey::KeyV => Some(0x0076),
        CanonicalKey::KeyW => Some(0x0077),
        CanonicalKey::KeyX => Some(0x0078),
        CanonicalKey::KeyY => Some(0x0079),
        CanonicalKey::KeyZ => Some(0x007A),
        CanonicalKey::Digit0 => Some(0x0030),
        CanonicalKey::Digit1 => Some(0x0031),
        CanonicalKey::Digit2 => Some(0x0032),
        CanonicalKey::Digit3 => Some(0x0033),
        CanonicalKey::Digit4 => Some(0x0034),
        CanonicalKey::Digit5 => Some(0x0035),
        CanonicalKey::Digit6 => Some(0x0036),
        CanonicalKey::Digit7 => Some(0x0037),
        CanonicalKey::Digit8 => Some(0x0038),
        CanonicalKey::Digit9 => Some(0x0039),
        CanonicalKey::Space => Some(0x0020),
        CanonicalKey::Minus => Some(0x002D),
        CanonicalKey::Equal => Some(0x003D),
        CanonicalKey::BracketLeft => Some(0x005B),
        CanonicalKey::BracketRight => Some(0x005D),
        CanonicalKey::Backslash => Some(0x005C),
        CanonicalKey::Semicolon => Some(0x003B),
        CanonicalKey::Quote => Some(0x0027),
        CanonicalKey::Backquote => Some(0x0060),
        CanonicalKey::Comma => Some(0x002C),
        CanonicalKey::Period => Some(0x002E),
        CanonicalKey::Slash => Some(0x002F),
        CanonicalKey::Backspace => Some(0xFF08),
        CanonicalKey::Tab => Some(0xFF09),
        CanonicalKey::Enter => Some(0xFF0D),
        CanonicalKey::Escape => Some(0xFF1B),
        CanonicalKey::Home => Some(0xFF50),
        CanonicalKey::ArrowLeft => Some(0xFF51),
        CanonicalKey::ArrowUp => Some(0xFF52),
        CanonicalKey::ArrowRight => Some(0xFF53),
        CanonicalKey::ArrowDown => Some(0xFF54),
        CanonicalKey::PageUp => Some(0xFF55),
        CanonicalKey::PageDown => Some(0xFF56),
        CanonicalKey::End => Some(0xFF57),
        CanonicalKey::Insert => Some(0xFF63),
        CanonicalKey::Delete => Some(0xFFFF),
        CanonicalKey::F1 => Some(0xFFBE),
        CanonicalKey::F2 => Some(0xFFBF),
        CanonicalKey::F3 => Some(0xFFC0),
        CanonicalKey::F4 => Some(0xFFC1),
        CanonicalKey::F5 => Some(0xFFC2),
        CanonicalKey::F6 => Some(0xFFC3),
        CanonicalKey::F7 => Some(0xFFC4),
        CanonicalKey::F8 => Some(0xFFC5),
        CanonicalKey::F9 => Some(0xFFC6),
        CanonicalKey::F10 => Some(0xFFC7),
        CanonicalKey::F11 => Some(0xFFC8),
        CanonicalKey::F12 => Some(0xFFC9),
    }
}

pub const fn x11_keymap_has_keycode(keymap: &[u8; 32], keycode: u8) -> bool {
    if keycode == 0 {
        return false;
    }
    let byte_idx = (keycode / 8) as usize;
    let bit_mask = 1u8 << (keycode % 8);
    (keymap[byte_idx] & bit_mask) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hotkey_specs_and_terminal_shortcuts() {
        let parsed = parse_hotkey_spec("Ctrl+Shift+V");
        assert!(parsed.is_some());
        if let Some(p) = parsed {
            assert_eq!(windows_vk_for_key(p.key), 0x56);
            assert_eq!(macos_virtual_keycode(p.key), Some(MACOS_VK_ANSI_V));
            assert_eq!(x11_keysym_for_key(p.key), Some(0x0076));
        }
        assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::Linux, "Alacritty"),
            PasteShortcut::CtrlShiftV
        );
        assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::Windows, "WindowsTerminal.exe"),
            PasteShortcut::PrimaryV
        );
        assert_eq!(
            preferred_paste_shortcut_for_app(OsKind::MacOs, "kitty"),
            PasteShortcut::PrimaryV
        );
    }
}
