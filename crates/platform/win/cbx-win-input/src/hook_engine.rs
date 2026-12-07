//! Pure-Rust decision state machines driving the Windows `WH_KEYBOARD_LL` runtime `Win+*`
//! fallback hook and Settings shortcut recording capture.

use std::time::{Duration, Instant};

use cbx_model::HotkeyEventKind;
use cbx_plat_input::{
    CapturedHotkeyEvent, HotkeyModifiers, PlannedHookBinding, is_reserved_system_key,
};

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

/// Win32 power-management broadcast message ID (`WM_POWERBROADCAST`).
pub(crate) const WM_POWERBROADCAST_MSG: u32 = 0x0218;
/// System resumed from sleep/hibernation with user interaction (`PBT_APMRESUMESUSPEND`).
pub(crate) const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
/// System resumed automatically from sleep/hibernation (`PBT_APMRESUMEAUTOMATIC`).
pub(crate) const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

/// Returns `true` when `(msg, wparam)` represents a Windows sleep/hibernate wake event that
/// requires reinstalling `WH_KEYBOARD_LL` and clearing any latched key state.
pub(crate) const fn is_power_resume_event(msg: u32, wparam: usize) -> bool {
    msg == WM_POWERBROADCAST_MSG
        && (wparam == PBT_APMRESUMESUSPEND_PARAM || wparam == PBT_APMRESUMEAUTOMATIC_PARAM)
}

/// Normalized keyboard event fed into pure-Rust hook/capture decision engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawKeyInput {
    pub(crate) vk: u32,
    pub(crate) is_key_down: bool,
    pub(crate) is_injected_self: bool,
    pub(crate) physical_mods: HotkeyModifiers,
}

/// Output of [`HookDecisionEngine::process`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct HookDecision {
    pub(crate) suppress: bool,
    pub(crate) send_win_mask: bool,
    pub(crate) emit: Option<HotkeyEventKind>,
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
pub(crate) struct CaptureDecision {
    pub(crate) suppress: bool,
    pub(crate) send_win_mask: bool,
    pub(crate) event: Option<CapturedHotkeyEvent>,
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
pub(crate) struct HookDecisionEngine {
    bindings: Vec<PlannedHookBinding>,
    swallowed_vks: Vec<(u32, Instant)>,
}

impl HookDecisionEngine {
    pub(crate) fn new(bindings: Vec<PlannedHookBinding>) -> Self {
        Self {
            bindings,
            swallowed_vks: Vec::new(),
        }
    }

    pub(crate) fn reset_latched_state(&mut self) {
        self.swallowed_vks.clear();
    }

    pub(crate) fn process(&mut self, input: RawKeyInput) -> HookDecision {
        self.process_at(input, Instant::now())
    }

    pub(crate) fn process_at(&mut self, input: RawKeyInput, now: Instant) -> HookDecision {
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
pub(crate) struct CaptureDecisionEngine {
    swallowed_vks: Vec<(u32, Instant)>,
}

impl CaptureDecisionEngine {
    pub(crate) fn new() -> Self {
        Self {
            swallowed_vks: Vec::new(),
        }
    }

    pub(crate) fn process(&mut self, input: RawKeyInput) -> CaptureDecision {
        self.process_at(input, Instant::now())
    }

    pub(crate) fn process_at(&mut self, input: RawKeyInput, now: Instant) -> CaptureDecision {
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
