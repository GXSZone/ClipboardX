#![forbid(unsafe_code)]

//! L1 contract micro-crate (`PL-05`): zero-`enigo` OS-native synthetic paste/key injection,
//! physical key/mouse polling, and event-driven global hotkey registration (including `Win+V`).

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};

/// Target OS paste chord variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PasteShortcut {
    /// Default OS paste shortcut (`Ctrl+V` on Windows/Linux, `Cmd+V` on macOS).
    Standard,
    /// Terminal-friendly paste shortcut (`Ctrl+Shift+V` on Windows/Linux).
    CtrlShiftV,
}

/// Callback invoked whenever a registered global hotkey fires.
pub type HotkeyCallback = Box<dyn Fn(HotkeyEventKind) + Send + Sync>;

/// RAII handle unregistering global hotkeys and low-level hooks on its owning thread on drop.
pub struct HotkeyRegistrationGuard {
    on_drop: Option<Box<dyn FnOnce()>>,
}

impl HotkeyRegistrationGuard {
    pub fn new(on_drop: impl FnOnce() + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn noop() -> Self {
        Self { on_drop: None }
    }
}

impl Drop for HotkeyRegistrationGuard {
    fn drop(&mut self) {
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

/// Normalized shortcut binding parsed from a human-readable spec like `"Alt+V"` or `"Cmd+Shift+V"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ParsedHotkeySpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub main_key: String,
}

/// Parses a shortcut string into a normalized [`ParsedHotkeySpec`].
pub fn parse_hotkey_spec(spec: &str) -> Option<ParsedHotkeySpec> {
    let mut parsed = ParsedHotkeySpec {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
        main_key: String::new(),
    };
    for raw in spec.split('+') {
        let tok = raw.trim().to_ascii_lowercase();
        if tok.is_empty() {
            continue;
        }
        match tok.as_str() {
            "ctrl" | "control" => parsed.ctrl = true,
            "alt" | "option" => parsed.alt = true,
            "shift" => parsed.shift = true,
            "win" | "super" | "cmd" | "command" | "meta" => parsed.meta = true,
            other => parsed.main_key = other.to_owned(),
        }
    }
    if parsed.main_key.is_empty() {
        None
    } else {
        Some(parsed)
    }
}

/// Single-responsibility OS backend contract for native synthetic input & global hotkeys.
pub trait InputAndHotkeyBackend: Send + Sync {
    /// Physical modifier/key/mouse button state probes.
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool;
    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool;
    fn are_any_modifiers_held(&self) -> bool;
    fn is_left_mouse_button_down(&self) -> bool;
    fn is_any_mouse_button_down(&self) -> bool;

    /// Returns `true` when OS accessibility / synthetic input trust is granted.
    fn is_accessibility_trusted(&self) -> bool;

    /// Returns `true` when OS Secure Event Input blocks synthetic keystrokes (macOS password fields).
    fn is_secure_event_input_enabled(&self) -> bool {
        false
    }

    /// Injects an OS-native paste chord (`SendInput` / `CGEvent` / `XTest`, strictly zero `enigo`).
    fn simulate_paste(&self, shortcut: PasteShortcut) -> Result<(), PlatformError>;

    /// Injects a single control key tap (`Tab` / `Enter`) for account autofill.
    fn simulate_key_tap(&self, key: SimulatedKey) -> Result<(), PlatformError>;

    /// Registers global hotkeys (`toggle`, `compact`, `pause`) and routes events via `callback`.
    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError>;

    /// Re-arms low-level hooks after `PowerEvent::SystemResumed`.
    fn on_power_resumed(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cross_platform_hotkey_specs() {
        let win_v = parse_hotkey_spec("Win+V");
        assert!(win_v.is_some());
        if let Some(p) = win_v {
            assert!(p.meta && !p.ctrl && !p.alt && !p.shift);
            assert_eq!(p.main_key, "v");
        }
        let mac = parse_hotkey_spec("Cmd+Shift+V");
        assert!(mac.is_some());
        if let Some(p) = mac {
            assert!(p.meta && p.shift && p.main_key == "v");
        }
        assert!(parse_hotkey_spec("Ctrl+Alt").is_none());
    }
}
