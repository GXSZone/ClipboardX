use std::time::{Duration, Instant};

use cbx_model::HotkeyEventKind;
use cbx_win_input::{
    HookBinding, HookDecisionEngine, HookModifiers, RawKeyInput, is_power_resume_event,
    is_reserved_system_key,
};
use proptest::prelude::*;

const VK_V: u32 = 0x56;
const VK_L: u32 = 0x4C;
const VK_DELETE: u32 = 0x2E;

fn arb_mods() -> impl Strategy<Value = HookModifiers> {
    (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()).prop_map(
        |(ctrl, alt, shift, meta)| HookModifiers {
            ctrl,
            alt,
            shift,
            meta,
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Security red-line: Even if a caller maliciously registers `Win+L` or `Ctrl+Alt+Delete`,
    /// `HookDecisionEngine` NEVER suppresses or emits events for reserved Windows security chords.
    #[test]
    fn hook_engine_never_intercepts_win_l_or_ctrl_alt_delete(
        is_down in any::<bool>(),
        extra_shift in any::<bool>(),
        dt_ms in 0u64..=5000,
    ) {
        let mut engine = HookDecisionEngine::new(vec![
            HookBinding {
                pressed_event: HotkeyEventKind::TogglePanelPressed,
                released_event: Some(HotkeyEventKind::TogglePanelReleased),
                modifiers: HookModifiers { ctrl: false, alt: false, shift: false, meta: true },
                vk: VK_L,
            },
            HookBinding {
                pressed_event: HotkeyEventKind::TogglePanelPressed,
                released_event: None,
                modifiers: HookModifiers { ctrl: true, alt: true, shift: false, meta: false },
                vk: VK_DELETE,
            },
        ]);
        let now = Instant::now() + Duration::from_millis(dt_ms);

        let win_l = HookModifiers { ctrl: false, alt: false, shift: extra_shift, meta: true };
        prop_assert!(is_reserved_system_key(win_l, VK_L));
        let d1 = engine.process_at(
            RawKeyInput { vk: VK_L, is_key_down: is_down, is_injected_self: false, physical_mods: win_l },
            now,
        );
        prop_assert!(!d1.suppress);
        prop_assert_eq!(d1.emit, None);

        let cad = HookModifiers { ctrl: true, alt: true, shift: extra_shift, meta: false };
        prop_assert!(is_reserved_system_key(cad, VK_DELETE));
        let d2 = engine.process_at(
            RawKeyInput { vk: VK_DELETE, is_key_down: is_down, is_injected_self: false, physical_mods: cad },
            now,
        );
        prop_assert!(!d2.suppress);
        prop_assert_eq!(d2.emit, None);
    }

    /// Self-injected events always pass through; swallowed keys self-heal after 3s TTL
    /// and immediately after `reset_latched_state()` (sleep/resume).
    #[test]
    fn hook_engine_passes_self_injected_and_recovers_after_ttl_or_reset(
        mods in arb_mods(),
        vk in prop_oneof![Just(VK_V), Just(0x41u32), Just(0x43u32)],
        is_down in any::<bool>(),
        sleep_reset in any::<bool>(),
    ) {
        let mut engine = HookDecisionEngine::new(vec![HookBinding {
            pressed_event: HotkeyEventKind::TogglePanelPressed,
            released_event: Some(HotkeyEventKind::TogglePanelReleased),
            modifiers: HookModifiers { ctrl: false, alt: false, shift: false, meta: true },
            vk: VK_V,
        }]);
        let t0 = Instant::now();

        // Any self-injected key must pass untouched.
        let self_dec = engine.process_at(
            RawKeyInput { vk, is_key_down: is_down, is_injected_self: true, physical_mods: mods },
            t0,
        );
        prop_assert!(!self_dec.suppress);
        prop_assert_eq!(self_dec.emit, None);

        // Press Win+V -> suppressed & emitted once; repeat within 1s suppressed without re-emit.
        let win_mods = HookModifiers { ctrl: false, alt: false, shift: false, meta: true };
        let first = engine.process_at(
            RawKeyInput { vk: VK_V, is_key_down: true, is_injected_self: false, physical_mods: win_mods },
            t0,
        );
        prop_assert!(first.suppress);
        prop_assert_eq!(first.emit, Some(HotkeyEventKind::TogglePanelPressed));

        let repeat = engine.process_at(
            RawKeyInput { vk: VK_V, is_key_down: true, is_injected_self: false, physical_mods: win_mods },
            t0 + Duration::from_millis(500),
        );
        prop_assert!(repeat.suppress);
        prop_assert_eq!(repeat.emit, None);

        // Either power-resume reset or >3s TTL clears the latched key so next press works.
        let t_next = if sleep_reset {
            engine.reset_latched_state();
            t0 + Duration::from_millis(600)
        } else {
            t0 + Duration::from_millis(3_500)
        };
        let recovered = engine.process_at(
            RawKeyInput { vk: VK_V, is_key_down: true, is_injected_self: false, physical_mods: win_mods },
            t_next,
        );
        prop_assert_eq!(recovered.emit, Some(HotkeyEventKind::TogglePanelPressed));
    }

    #[test]
    fn power_resume_predicate_matches_exact_win32_codes(msg in any::<u32>(), wparam in any::<usize>()) {
        let expected = msg == 0x0218 && (wparam == 0x0007 || wparam == 0x0012);
        prop_assert_eq!(is_power_resume_event(msg, wparam), expected);
    }
}
