#![forbid(unsafe_code)]

use std::time::Instant;

use clipboardx_model::{HotkeyEventKind, HotkeyTriggerMode, PlatformError};
pub use clipboardx_platform_shared::HotkeyModifiers;
use clipboardx_platform_shared::{
    CanonicalKey, parse_hotkey_spec as parse_shared_hotkey_spec, windows_vk_for_key,
};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

mod win_hook_adapter;

pub use win_hook_adapter::{CapturedHotkeyEvent, HotkeyCaptureGuard, start_hotkey_capture};

use win_hook_adapter::{ALLOW_WINDOWS_HOOK_FALLBACK, PlannedHookBinding, SystemHookBridge};

const VK_DELETE: u32 = 0x2E;
const VK_L: u32 = 0x4C;

/// Canonical parsed representation of a hotkey string (SSOT across `global-hotkey` and hooks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub modifiers: HotkeyModifiers,
    pub code: Code,
    pub vk: u32,
}

impl ParsedHotkey {
    pub fn to_global_hotkey(self) -> HotKey {
        HotKey::new(to_global_modifiers(self.modifiers), self.code)
    }
}

fn to_global_modifiers(mods: HotkeyModifiers) -> Option<Modifiers> {
    let mut out = Modifiers::empty();
    if mods.ctrl {
        out |= Modifiers::CONTROL;
    }
    if mods.alt {
        out |= Modifiers::ALT;
    }
    if mods.shift {
        out |= Modifiers::SHIFT;
    }
    if mods.meta {
        out |= Modifiers::META;
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Manages registration and translation of OS global hotkeys, with on-demand Windows
/// `WH_KEYBOARD_LL` fallback exclusively for OS-claimed `Win+*` combinations.
pub struct HotkeyService {
    manager: GlobalHotKeyManager,
    toggle_id: u32,
    compact_id: u32,
    pause_id: u32,
    registered: Vec<HotKey>,
    hook: SystemHookBridge,
}

impl HotkeyService {
    pub fn register(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
    ) -> Result<Self, PlatformError> {
        Self::register_inner(toggle_spec, compact_spec, pause_spec, None)
    }

    /// Registers all three global hotkeys while strictly enforcing availability only for
    /// `required_slot` (the slot currently being edited by the user). Unchanged slots that
    /// conflict with another OS application are skipped with a warning instead of rolling back
    /// the newly edited shortcut (e.g. setting `Win+V` must not fail when `Ctrl+Alt+P` is taken).
    pub fn register_for_slot(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: HotkeyEventKind,
    ) -> Result<Self, PlatformError> {
        Self::register_inner(toggle_spec, compact_spec, pause_spec, Some(required_slot))
    }

    /// Returns `true` when at least one `Win+*` slot is currently served via the Windows
    /// low-level keyboard hook instead of `RegisterHotKey`.
    pub const fn is_system_hook_active(&self) -> bool {
        self.hook.is_active()
    }

    fn register_inner(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
    ) -> Result<Self, PlatformError> {
        let toggle_parsed = parse_hotkey_spec(toggle_spec)?;
        let compact_parsed = parse_hotkey_spec(compact_spec)?;
        let pause_parsed = parse_hotkey_spec(pause_spec)?;

        validate_hotkey_policy(toggle_spec, &toggle_parsed)?;
        validate_hotkey_policy(compact_spec, &compact_parsed)?;
        validate_hotkey_policy(pause_spec, &pause_parsed)?;

        let toggle_hk = toggle_parsed.to_global_hotkey();
        let compact_hk = compact_parsed.to_global_hotkey();
        let pause_hk = pause_parsed.to_global_hotkey();

        if toggle_hk.id() == compact_hk.id()
            || toggle_hk.id() == pause_hk.id()
            || compact_hk.id() == pause_hk.id()
        {
            return Err(PlatformError::Hotkey(
                "duplicate shortcut assigned to multiple actions".to_owned(),
            ));
        }

        let manager = GlobalHotKeyManager::new()
            .map_err(|err| PlatformError::Hotkey(format!("init hotkey manager failed: {err}")))?;

        let slots = [
            (
                toggle_spec,
                toggle_parsed,
                toggle_hk,
                HotkeyEventKind::TogglePanelPressed,
            ),
            (
                compact_spec,
                compact_parsed,
                compact_hk,
                HotkeyEventKind::ToggleCompactPressed,
            ),
            (
                pause_spec,
                pause_parsed,
                pause_hk,
                HotkeyEventKind::TogglePausePressed,
            ),
        ];

        let plan = register_slots_with(
            slots,
            required_slot,
            ALLOW_WINDOWS_HOOK_FALLBACK,
            |hk| manager.register(hk).map_err(|err| err.to_string()),
            |regs| {
                let _ = manager.unregister_all(regs);
            },
        )?;
        let registered = plan.registered;

        let hook = match SystemHookBridge::start(plan.hook_bindings) {
            Ok(bridge) => bridge,
            Err(err) => {
                let _ = manager.unregister_all(&registered);
                return Err(err);
            }
        };

        Ok(Self {
            manager,
            toggle_id: toggle_hk.id(),
            compact_id: compact_hk.id(),
            pause_id: pause_hk.id(),
            registered,
            hook,
        })
    }

    /// Non-blocking poll for global hotkey events matching registered actions.
    pub fn poll_event(&self) -> Option<HotkeyEventKind> {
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
        self.hook.poll_event()
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        self.hook.stop();
        let _ = self.manager.unregister_all(&self.registered);
    }
}

struct SlotRegistrationPlan {
    registered: Vec<HotKey>,
    hook_bindings: Vec<PlannedHookBinding>,
}

fn register_slots_with<R, U>(
    slots: [(&str, ParsedHotkey, HotKey, HotkeyEventKind); 3],
    required_slot: Option<HotkeyEventKind>,
    allow_windows_hook_fallback: bool,
    mut register_fn: R,
    mut rollback_fn: U,
) -> Result<SlotRegistrationPlan, PlatformError>
where
    R: FnMut(HotKey) -> Result<(), String>,
    U: FnMut(&[HotKey]),
{
    let mut registered = Vec::with_capacity(3);
    let mut hook_bindings = Vec::new();

    for (spec, parsed, hk, event) in slots {
        let required = required_slot == Some(event);
        match register_fn(hk) {
            Ok(()) => registered.push(hk),
            Err(err) => {
                if allow_windows_hook_fallback && can_fallback_to_windows_hook(&parsed) {
                    hook_bindings.push(PlannedHookBinding {
                        event,
                        modifiers: parsed.modifiers,
                        vk: parsed.vk,
                    });
                    continue;
                }
                if required {
                    rollback_fn(&registered);
                    return Err(PlatformError::Hotkey(format!(
                        "register {spec} failed: {err}"
                    )));
                }
                tracing::warn!(
                    shortcut = spec,
                    error = %err,
                    "secondary global hotkey already claimed by another app; skipping slot"
                );
            }
        }
    }

    Ok(SlotRegistrationPlan {
        registered,
        hook_bindings,
    })
}

const fn can_fallback_to_windows_hook(parsed: &ParsedHotkey) -> bool {
    parsed.modifiers.meta && !is_reserved_system_key(parsed.modifiers, parsed.vk)
}

/// Pure state machine driving `Toggle`, `HoldToPeek`, and `SmartHybrid` window visibility.
#[derive(Debug, Clone)]
pub struct HotkeyTriggerStateMachine {
    visible: bool,
    pressed_at: Option<Instant>,
    hold_session_active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerOutcome {
    None,
    Show,
    Hide,
}

impl Default for HotkeyTriggerStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyTriggerStateMachine {
    pub const fn new() -> Self {
        Self {
            visible: false,
            pressed_at: None,
            hold_session_active: false,
        }
    }

    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    pub const fn needs_modifier_polling(&self) -> bool {
        self.visible && self.hold_session_active
    }

    /// Handles global hotkey press according to the configured trigger mode.
    pub fn on_hotkey_pressed(&mut self, mode: HotkeyTriggerMode, now: Instant) -> TriggerOutcome {
        if self.visible {
            // Suppress OS auto-repeat `WM_HOTKEY` events emitted while the user is still holding
            // the same shortcut combination during a HoldToPeek / SmartHybrid gesture.
            if self.hold_session_active {
                return TriggerOutcome::None;
            }
            self.visible = false;
            self.pressed_at = None;
            self.hold_session_active = false;
            return TriggerOutcome::Hide;
        }

        self.visible = true;
        self.pressed_at = Some(now);
        self.hold_session_active = matches!(
            mode,
            HotkeyTriggerMode::HoldToPeek | HotkeyTriggerMode::SmartHybrid
        );
        TriggerOutcome::Show
    }

    /// Polled periodically only while visible in Hold/SmartHybrid mode;
    /// returns `TriggerOutcome::Hide` when the user releases the modifier after holding.
    pub fn on_modifier_tick(
        &mut self,
        mode: HotkeyTriggerMode,
        modifier_still_held: bool,
        hold_threshold_ms: u64,
        now: Instant,
    ) -> TriggerOutcome {
        if !self.visible || !self.hold_session_active {
            return TriggerOutcome::None;
        }

        if modifier_still_held {
            return TriggerOutcome::None;
        }

        match mode {
            HotkeyTriggerMode::Toggle => {
                self.hold_session_active = false;
                TriggerOutcome::None
            }
            HotkeyTriggerMode::HoldToPeek => {
                self.visible = false;
                self.hold_session_active = false;
                self.pressed_at = None;
                TriggerOutcome::Hide
            }
            HotkeyTriggerMode::SmartHybrid => {
                let held_ms = self
                    .pressed_at
                    .map(|t| now.saturating_duration_since(t).as_millis() as u64)
                    .unwrap_or(0);
                self.hold_session_active = false;
                if held_ms >= hold_threshold_ms {
                    // Long hold: hide immediately upon release.
                    self.visible = false;
                    self.pressed_at = None;
                    TriggerOutcome::Hide
                } else {
                    // Quick tap (< 260ms): promote to persistent toggle mode.
                    TriggerOutcome::None
                }
            }
        }
    }

    /// Called when the window is hidden explicitly (Esc / paste / focus loss).
    pub fn mark_hidden(&mut self) {
        self.visible = false;
        self.pressed_at = None;
        self.hold_session_active = false;
    }

    /// Marks the panel as visible when opened via startup, tray icon, capsule click, or IPC wake,
    /// without disturbing an active hotkey hold-to-peek session.
    pub fn mark_shown(&mut self) {
        self.visible = true;
    }
}

/// Returns `true` if the shortcut string represents a Windows security-reserved combination
/// (`Win+L` or `Ctrl+Alt+Delete`) that must never be overridden.
pub fn is_reserved_system_hotkey(spec: &str) -> bool {
    parse_hotkey_spec(spec)
        .map(|parsed| is_reserved_system_key(parsed.modifiers, parsed.vk))
        .unwrap_or(false)
}

const fn is_reserved_system_key(mods: HotkeyModifiers, vk: u32) -> bool {
    (mods.meta && vk == VK_L) || (mods.ctrl && mods.alt && vk == VK_DELETE)
}

/// Validates that a parsed shortcut is permitted under ClipboardX safety policy.
pub fn validate_hotkey_policy(spec: &str, parsed: &ParsedHotkey) -> Result<(), PlatformError> {
    if is_reserved_system_key(parsed.modifiers, parsed.vk) {
        return Err(PlatformError::Hotkey(format!(
            "reserved system security shortcut '{spec}' cannot be overridden"
        )));
    }
    Ok(())
}

/// Parses human-readable shortcut strings such as `"Alt+V"`, `"Win+E"`, `"Ctrl+\\"`, `"Cmd+Shift+V"`.
pub fn parse_hotkey_spec(spec: &str) -> Result<ParsedHotkey, PlatformError> {
    let parsed = parse_shared_hotkey_spec(spec)
        .ok_or_else(|| PlatformError::Hotkey(format!("unsupported hotkey '{spec}'")))?;
    let code = canonical_key_to_global_code(parsed.key)
        .ok_or_else(|| PlatformError::Hotkey(format!("unsupported key in '{spec}'")))?;
    Ok(ParsedHotkey {
        modifiers: parsed.modifiers,
        code,
        vk: windows_vk_for_key(parsed.key),
    })
}

/// Parses a shortcut string directly into a `global_hotkey::hotkey::HotKey`.
pub fn parse_hotkey(spec: &str) -> Result<HotKey, PlatformError> {
    parse_hotkey_spec(spec).map(ParsedHotkey::to_global_hotkey)
}

const fn canonical_key_to_global_code(key: CanonicalKey) -> Option<Code> {
    match key {
        CanonicalKey::KeyA => Some(Code::KeyA),
        CanonicalKey::KeyB => Some(Code::KeyB),
        CanonicalKey::KeyC => Some(Code::KeyC),
        CanonicalKey::KeyD => Some(Code::KeyD),
        CanonicalKey::KeyE => Some(Code::KeyE),
        CanonicalKey::KeyF => Some(Code::KeyF),
        CanonicalKey::KeyG => Some(Code::KeyG),
        CanonicalKey::KeyH => Some(Code::KeyH),
        CanonicalKey::KeyI => Some(Code::KeyI),
        CanonicalKey::KeyJ => Some(Code::KeyJ),
        CanonicalKey::KeyK => Some(Code::KeyK),
        CanonicalKey::KeyL => Some(Code::KeyL),
        CanonicalKey::KeyM => Some(Code::KeyM),
        CanonicalKey::KeyN => Some(Code::KeyN),
        CanonicalKey::KeyO => Some(Code::KeyO),
        CanonicalKey::KeyP => Some(Code::KeyP),
        CanonicalKey::KeyQ => Some(Code::KeyQ),
        CanonicalKey::KeyR => Some(Code::KeyR),
        CanonicalKey::KeyS => Some(Code::KeyS),
        CanonicalKey::KeyT => Some(Code::KeyT),
        CanonicalKey::KeyU => Some(Code::KeyU),
        CanonicalKey::KeyV => Some(Code::KeyV),
        CanonicalKey::KeyW => Some(Code::KeyW),
        CanonicalKey::KeyX => Some(Code::KeyX),
        CanonicalKey::KeyY => Some(Code::KeyY),
        CanonicalKey::KeyZ => Some(Code::KeyZ),
        CanonicalKey::Digit0 => Some(Code::Digit0),
        CanonicalKey::Digit1 => Some(Code::Digit1),
        CanonicalKey::Digit2 => Some(Code::Digit2),
        CanonicalKey::Digit3 => Some(Code::Digit3),
        CanonicalKey::Digit4 => Some(Code::Digit4),
        CanonicalKey::Digit5 => Some(Code::Digit5),
        CanonicalKey::Digit6 => Some(Code::Digit6),
        CanonicalKey::Digit7 => Some(Code::Digit7),
        CanonicalKey::Digit8 => Some(Code::Digit8),
        CanonicalKey::Digit9 => Some(Code::Digit9),
        CanonicalKey::F1 => Some(Code::F1),
        CanonicalKey::F2 => Some(Code::F2),
        CanonicalKey::F3 => Some(Code::F3),
        CanonicalKey::F4 => Some(Code::F4),
        CanonicalKey::F5 => Some(Code::F5),
        CanonicalKey::F6 => Some(Code::F6),
        CanonicalKey::F7 => Some(Code::F7),
        CanonicalKey::F8 => Some(Code::F8),
        CanonicalKey::F9 => Some(Code::F9),
        CanonicalKey::F10 => Some(Code::F10),
        CanonicalKey::F11 => Some(Code::F11),
        CanonicalKey::F12 => Some(Code::F12),
        CanonicalKey::Space => Some(Code::Space),
        CanonicalKey::Tab => Some(Code::Tab),
        CanonicalKey::Enter => Some(Code::Enter),
        CanonicalKey::Backspace => Some(Code::Backspace),
        CanonicalKey::Escape => None,
        CanonicalKey::Insert => Some(Code::Insert),
        CanonicalKey::Delete => Some(Code::Delete),
        CanonicalKey::Home => Some(Code::Home),
        CanonicalKey::End => Some(Code::End),
        CanonicalKey::PageUp => Some(Code::PageUp),
        CanonicalKey::PageDown => Some(Code::PageDown),
        CanonicalKey::ArrowUp => Some(Code::ArrowUp),
        CanonicalKey::ArrowDown => Some(Code::ArrowDown),
        CanonicalKey::ArrowLeft => Some(Code::ArrowLeft),
        CanonicalKey::ArrowRight => Some(Code::ArrowRight),
        CanonicalKey::Backslash => Some(Code::Backslash),
        CanonicalKey::Backquote => Some(Code::Backquote),
        CanonicalKey::Minus => Some(Code::Minus),
        CanonicalKey::Equal => Some(Code::Equal),
        CanonicalKey::BracketLeft => Some(Code::BracketLeft),
        CanonicalKey::BracketRight => Some(Code::BracketRight),
        CanonicalKey::Semicolon => Some(Code::Semicolon),
        CanonicalKey::Quote => Some(Code::Quote),
        CanonicalKey::Comma => Some(Code::Comma),
        CanonicalKey::Period => Some(Code::Period),
        CanonicalKey::Slash => Some(Code::Slash),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const WIN_ONLY: HotkeyModifiers = HotkeyModifiers {
        ctrl: false,
        alt: false,
        shift: false,
        meta: true,
    };

    #[test]
    fn parses_default_and_extended_shortcuts() {
        assert!(parse_hotkey("Alt+V").is_ok());
        assert!(parse_hotkey("Win+E").is_ok());
        assert!(parse_hotkey("Win+V").is_ok());
        assert!(parse_hotkey("Ctrl+\\").is_ok());
        assert!(parse_hotkey("Ctrl+Alt+P").is_ok());
        assert!(parse_hotkey("Cmd+Shift+V").is_ok());
        assert!(parse_hotkey("Ctrl+Shift+1").is_ok());
        assert!(parse_hotkey("Alt+F8").is_ok());
        assert!(parse_hotkey("Ctrl+Shift+;").is_ok());
        assert!(parse_hotkey("Alt+Insert").is_ok());
        assert!(parse_hotkey("Ctrl+PageDown").is_ok());
        assert!(parse_hotkey("Escape").is_err());

        let win_e = parse_hotkey_spec("Win+E");
        assert!(win_e.is_ok());
        if let Ok(parsed) = win_e {
            assert_eq!(parsed.modifiers, WIN_ONLY);
            assert_eq!(parsed.vk, 0x45);
            assert_eq!(parsed.code, Code::KeyE);
        }
    }

    #[test]
    fn policy_rejects_security_reserved_keys_and_allows_win_e() {
        assert!(is_reserved_system_hotkey("Win+L"));
        assert!(is_reserved_system_hotkey("Ctrl+Win+L"));
        assert!(is_reserved_system_hotkey("Shift+Win+L"));
        assert!(is_reserved_system_hotkey("Ctrl+Alt+Delete"));

        assert!(!is_reserved_system_hotkey("Win+E"));
        assert!(!is_reserved_system_hotkey("Win+V"));
        assert!(!is_reserved_system_hotkey("Alt+V"));
        assert!(!is_reserved_system_hotkey("Ctrl+Alt+P"));

        if let Ok(parsed) = parse_hotkey_spec("Win+L") {
            assert!(validate_hotkey_policy("Win+L", &parsed).is_err());
        }
        if let Ok(parsed) = parse_hotkey_spec("Win+E") {
            assert!(validate_hotkey_policy("Win+E", &parsed).is_ok());
        }
    }

    #[test]
    fn smart_hybrid_distinguishes_quick_tap_and_long_hold() {
        let mut sm = HotkeyTriggerStateMachine::new();
        let t0 = Instant::now();

        assert_eq!(
            sm.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t0),
            TriggerOutcome::Show
        );
        assert_eq!(
            sm.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                false,
                260,
                t0 + Duration::from_millis(100)
            ),
            TriggerOutcome::None
        );
        assert!(sm.is_visible());

        assert_eq!(
            sm.on_hotkey_pressed(
                HotkeyTriggerMode::SmartHybrid,
                t0 + Duration::from_millis(300)
            ),
            TriggerOutcome::Hide
        );
        assert!(!sm.is_visible());

        let t1 = t0 + Duration::from_secs(1);
        assert_eq!(
            sm.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t1),
            TriggerOutcome::Show
        );
        assert_eq!(
            sm.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                true,
                260,
                t1 + Duration::from_millis(300)
            ),
            TriggerOutcome::None
        );
        assert_eq!(
            sm.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                false,
                260,
                t1 + Duration::from_millis(400)
            ),
            TriggerOutcome::Hide
        );
        assert!(!sm.is_visible());
    }

    #[test]
    fn mark_shown_allows_first_hotkey_press_to_hide_startup_panel() {
        let mut sm = HotkeyTriggerStateMachine::new();
        sm.mark_shown();
        assert!(sm.is_visible());
        assert!(!sm.needs_modifier_polling());
        assert_eq!(
            sm.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, Instant::now()),
            TriggerOutcome::Hide
        );
        assert!(!sm.is_visible());
    }

    #[test]
    fn smart_hybrid_suppresses_os_auto_repeat_hotkey_during_hold() {
        let mut sm = HotkeyTriggerStateMachine::new();
        let t0 = Instant::now();
        assert_eq!(
            sm.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t0),
            TriggerOutcome::Show
        );
        assert_eq!(
            sm.on_hotkey_pressed(
                HotkeyTriggerMode::SmartHybrid,
                t0 + Duration::from_millis(500)
            ),
            TriggerOutcome::None
        );
        assert!(sm.is_visible());
        assert!(sm.needs_modifier_polling());

        assert_eq!(
            sm.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                false,
                260,
                t0 + Duration::from_millis(620)
            ),
            TriggerOutcome::Hide
        );
        assert!(!sm.is_visible());
    }

    #[test]
    fn hold_to_peek_suppresses_repeated_wm_hotkey_and_toggle_mode_still_toggles() {
        let mut hold_sm = HotkeyTriggerStateMachine::new();
        let t0 = Instant::now();
        assert_eq!(
            hold_sm.on_hotkey_pressed(HotkeyTriggerMode::HoldToPeek, t0),
            TriggerOutcome::Show
        );
        for offset_ms in [250, 300, 350, 400] {
            assert_eq!(
                hold_sm.on_hotkey_pressed(
                    HotkeyTriggerMode::HoldToPeek,
                    t0 + Duration::from_millis(offset_ms)
                ),
                TriggerOutcome::None
            );
            assert!(hold_sm.is_visible());
        }
        assert_eq!(
            hold_sm.on_modifier_tick(
                HotkeyTriggerMode::HoldToPeek,
                false,
                260,
                t0 + Duration::from_millis(450)
            ),
            TriggerOutcome::Hide
        );
        assert!(!hold_sm.is_visible());

        let mut toggle_sm = HotkeyTriggerStateMachine::new();
        assert_eq!(
            toggle_sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, t0),
            TriggerOutcome::Show
        );
        assert!(!toggle_sm.needs_modifier_polling());
        assert_eq!(
            toggle_sm.on_hotkey_pressed(HotkeyTriggerMode::Toggle, t0 + Duration::from_millis(120)),
            TriggerOutcome::Hide
        );
        assert!(!toggle_sm.is_visible());
    }

    #[test]
    fn slot_registration_enforces_only_edited_slot_and_never_blocks_unrelated_conflicts()
    -> Result<(), PlatformError> {
        let toggle_parsed = parse_hotkey_spec("Win+V")?;
        let compact_parsed = parse_hotkey_spec("Ctrl+\\")?;
        let pause_parsed = parse_hotkey_spec("Ctrl+Alt+P")?;
        let toggle_hk = toggle_parsed.to_global_hotkey();
        let compact_hk = compact_parsed.to_global_hotkey();
        let pause_hk = pause_parsed.to_global_hotkey();

        let make_slots = || {
            [
                (
                    "Win+V",
                    toggle_parsed,
                    toggle_hk,
                    HotkeyEventKind::TogglePanelPressed,
                ),
                (
                    "Ctrl+\\",
                    compact_parsed,
                    compact_hk,
                    HotkeyEventKind::ToggleCompactPressed,
                ),
                (
                    "Ctrl+Alt+P",
                    pause_parsed,
                    pause_hk,
                    HotkeyEventKind::TogglePausePressed,
                ),
            ]
        };

        let mut rolled_back = false;
        let plan = register_slots_with(
            make_slots(),
            Some(HotkeyEventKind::TogglePanelPressed),
            true,
            |hk| {
                if hk.id() == toggle_hk.id() || hk.id() == pause_hk.id() {
                    Err("already registered".to_owned())
                } else {
                    Ok(())
                }
            },
            |_| rolled_back = true,
        )?;
        assert!(!rolled_back);
        assert_eq!(plan.registered, vec![compact_hk]);
        assert_eq!(plan.hook_bindings.len(), 1);
        assert_eq!(
            plan.hook_bindings[0].event,
            HotkeyEventKind::TogglePanelPressed
        );
        assert_eq!(plan.hook_bindings[0].vk, 0x56);

        let mut rolled_back_ids = Vec::new();
        let err_res = register_slots_with(
            make_slots(),
            Some(HotkeyEventKind::TogglePausePressed),
            true,
            |hk| {
                if hk.id() == pause_hk.id() {
                    Err("occupied by another app".to_owned())
                } else {
                    Ok(())
                }
            },
            |regs| rolled_back_ids.extend(regs.iter().map(HotKey::id)),
        );
        assert!(err_res.is_err());
        assert_eq!(rolled_back_ids, vec![toggle_hk.id(), compact_hk.id()]);
        Ok(())
    }
}
