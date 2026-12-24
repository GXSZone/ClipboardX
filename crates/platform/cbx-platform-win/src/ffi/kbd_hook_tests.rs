//! Deterministic Win32 hook-stream classification, SendInput batch, and watchdog regressions.

#[test]
fn counterexample_partial_send_input_recovers_modifiers_the_truncated_prefix_changed() {
    use cbx_platform_shared::HeldModifierKeys;

    // Chord for a user holding Ctrl+Shift: [LShift up, V down, V up, LShift down].
    let inputs = build_paste_inputs_for_state(
        PasteShortcut::PrimaryV,
        HeldModifierKeys {
            left_ctrl: true,
            left_shift: true,
            ..HeldModifierKeys::default()
        },
    );
    let vk_of = |input: &INPUT| {
        // SAFETY: Every built input is `INPUT_KEYBOARD`.
        unsafe {
            (
                input.Anonymous.ki.wVk,
                (input.Anonymous.ki.dwFlags & KEYEVENTF_KEYUP).0 != 0,
            )
        }
    };

    // Complete batch: nothing to recover.
    assert!(recovery_inputs_after_partial_send(&inputs, inputs.len()).is_empty());
    assert!(recovery_inputs_after_partial_send(&inputs, inputs.len() + 3).is_empty());

    // Stopped after releasing the user's Shift: it must be pressed again, never left released.
    let after_shift_release = recovery_inputs_after_partial_send(&inputs, 1);
    assert_eq!(after_shift_release.len(), 1);
    assert_eq!(vk_of(&after_shift_release[0]), (VK_LSHIFT, false));

    // Stopped after pressing V: V must be released and Shift pressed again.
    let after_v_down = recovery_inputs_after_partial_send(&inputs, 2);
    let mut released: Vec<_> = after_v_down.iter().map(vk_of).collect();
    released.sort_by_key(|(vk, _)| vk.0);
    assert_eq!(released, vec![(VK_V, true), (VK_LSHIFT, false)]);

    // Stopped after V was released: only the held Shift needs restoring.
    let after_v_up = recovery_inputs_after_partial_send(&inputs, 3);
    assert_eq!(
        after_v_up.iter().map(vk_of).collect::<Vec<_>>(),
        vec![(VK_LSHIFT, false)]
    );

    // Key tap [Tab down, Tab up] stopped halfway must release Tab.
    let tap = build_key_tap_inputs(SimulatedKey::Tab);
    let after_tap_down = recovery_inputs_after_partial_send(&tap, 1);
    assert_eq!(
        after_tap_down.iter().map(vk_of).collect::<Vec<_>>(),
        vec![(VK_TAB, true)]
    );
    assert!(recovery_inputs_after_partial_send(&tap, 0).is_empty());
}

use super::*;

#[test]
fn classify_hook_injection_separates_hardware_external_remapper_and_self_tags() {
    assert_eq!(classify_hook_injection(0, 0), KeyInjectionKind::Hardware);
    assert_eq!(
        classify_hook_injection(LLKHF_INJECTED.0, 0),
        KeyInjectionKind::ExternalInjected
    );
    assert_eq!(
        classify_hook_injection(LLKHF_INJECTED.0, CLIPBOARDX_MASK_EXTRA_INFO),
        KeyInjectionKind::SelfSynthesized
    );
    assert!(!should_refresh_hook_order(2_000, 500));
    assert!(should_refresh_hook_order(3_100, 500));
}

#[test]
fn passive_search_char_replay_maps_ascii_keys_and_shift_state() {
    assert_eq!(panel_search_char_to_vk_shift('a'), Some((0x41, false)));
    assert_eq!(panel_search_char_to_vk_shift('G'), Some((0x47, true)));
    assert_eq!(panel_search_char_to_vk_shift('7'), Some((0x37, false)));
    assert_eq!(panel_search_char_to_vk_shift('!'), Some((0x31, true)));
    assert_eq!(panel_search_char_to_vk_shift('?'), Some((0xBF, true)));
    assert_eq!(panel_search_char_to_vk_shift('中'), None);

    let lowercase = build_search_char_inputs('g', false).expect("lowercase mapping");
    assert_eq!(lowercase.len(), 2);
    // SAFETY: `build_search_char_inputs` initializes every entry as `INPUT_KEYBOARD`.
    unsafe {
        assert_eq!(lowercase[0].Anonymous.ki.wVk, VIRTUAL_KEY(0x47));
        assert_eq!(lowercase[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
        assert_eq!(lowercase[1].Anonymous.ki.wVk, VIRTUAL_KEY(0x47));
        assert_eq!(lowercase[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert!(
            lowercase
                .iter()
                .all(|input| input.Anonymous.ki.dwExtraInfo == CLIPBOARDX_MASK_EXTRA_INFO)
        );
    }

    let shifted = build_search_char_inputs('G', false).expect("shifted mapping");
    assert_eq!(shifted.len(), 4);
    // SAFETY: Every generated input is `INPUT_KEYBOARD`.
    unsafe {
        assert_eq!(shifted[0].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(shifted[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
        assert_eq!(shifted[1].Anonymous.ki.wVk, VIRTUAL_KEY(0x47));
        assert_eq!(shifted[2].Anonymous.ki.wVk, VIRTUAL_KEY(0x47));
        assert_eq!(shifted[2].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert_eq!(shifted[3].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(shifted[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
    }

    let already_shifted =
        build_search_char_inputs('G', true).expect("shift already physically held");
    assert_eq!(already_shifted.len(), 2);
    assert!(build_search_char_inputs('中', false).is_none());
}

#[test]
fn native_ctrl_v_input_batch_is_atomic_and_uses_vk_codes() {
    let inputs = build_paste_inputs_for_state(PasteShortcut::PrimaryV, HeldModifierKeys::default());
    assert_eq!(inputs.len(), 4);
    // SAFETY: `build_paste_inputs_for_state` initializes all entries as `INPUT_KEYBOARD` (`ki`).
    unsafe {
        for input in &inputs {
            assert_eq!(input.Anonymous.ki.dwExtraInfo, CLIPBOARDX_MASK_EXTRA_INFO);
        }
        assert_eq!(inputs[0].Anonymous.ki.wVk, VK_LCONTROL);
        assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
        assert_eq!(inputs[1].Anonymous.ki.wVk, VK_V);
        assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
        assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
        assert_eq!(inputs[2].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert_eq!(inputs[3].Anonymous.ki.wVk, VK_LCONTROL);
        assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
    }
}

#[test]
fn native_ctrl_shift_v_input_batch_releases_modifiers_in_reverse_order() {
    let inputs =
        build_paste_inputs_for_state(PasteShortcut::CtrlShiftV, HeldModifierKeys::default());
    assert_eq!(inputs.len(), 6);
    // SAFETY: `build_paste_inputs_for_state` initializes all entries as `INPUT_KEYBOARD` (`ki`).
    unsafe {
        assert_eq!(inputs[0].Anonymous.ki.wVk, VK_LCONTROL);
        assert_eq!(inputs[1].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
        assert_eq!(inputs[3].Anonymous.ki.wVk, VK_V);
        assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert_eq!(inputs[4].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(inputs[4].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert_eq!(inputs[5].Anonymous.ki.wVk, VK_LCONTROL);
        assert_eq!(inputs[5].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
    }
}

#[test]
fn native_key_tap_and_win_menu_mask_batches_carry_self_extra_info_tag() {
    for (key, expected_vk) in [
        (SimulatedKey::Tab, VK_TAB),
        (SimulatedKey::Enter, VK_RETURN),
    ] {
        let inputs = build_key_tap_inputs(key);
        // SAFETY: `build_key_tap_inputs` initializes both entries as `INPUT_KEYBOARD`.
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wVk, expected_vk);
            assert_eq!(
                inputs[0].Anonymous.ki.dwExtraInfo,
                CLIPBOARDX_MASK_EXTRA_INFO
            );
            assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        }
    }
    let mask = build_win_menu_mask_inputs();
    // SAFETY: `build_win_menu_mask_inputs` initializes both entries as `INPUT_KEYBOARD`.
    unsafe {
        assert_eq!(mask[0].Anonymous.ki.wVk, VIRTUAL_KEY(VK_WIN_MASK));
        assert_eq!(mask[0].Anonymous.ki.dwExtraInfo, CLIPBOARDX_MASK_EXTRA_INFO);
        assert_eq!(mask[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
    }
}

#[test]
fn property_lock_free_passive_key_ring_roundtrips_fifo_and_handles_mpmc_concurrency() {
    let ring = Arc::new(LockFreePassiveKeyRing::new());
    assert_eq!(ring.pop(), None);

    let sample = [
        PassivePanelKeyEvent::Action(cbx_domain::ShortcutAction::SelectNext),
        PassivePanelKeyEvent::Action(cbx_domain::ShortcutAction::QuickPasteIndex(3)),
        PassivePanelKeyEvent::TypeToSearch('a'),
        PassivePanelKeyEvent::TypeToSearch('中'),
    ];
    for ev in sample {
        ring.push(ev);
    }
    for expected in sample {
        assert_eq!(ring.pop(), Some(expected));
    }
    assert_eq!(ring.pop(), None);

    let done = Arc::new(AtomicBool::new(false));
    let mut producers = Vec::new();
    for tid in 0..4u32 {
        let r = Arc::clone(&ring);
        producers.push(thread::spawn(move || {
            for step in 0..300u32 {
                let ch = char::from_u32(('a' as u32) + ((tid + step) % 26)).unwrap_or('a');
                r.push(PassivePanelKeyEvent::TypeToSearch(ch));
            }
        }));
    }
    let r_clear = Arc::clone(&ring);
    let d_clear = Arc::clone(&done);
    let clearer = thread::spawn(move || {
        while !d_clear.load(Ordering::Acquire) {
            r_clear.clear();
            thread::yield_now();
        }
    });
    for handle in producers {
        assert!(handle.join().is_ok());
    }
    done.store(true, Ordering::Release);
    assert!(clearer.join().is_ok());
    ring.clear();
    assert_eq!(ring.pop(), None);
}

#[test]
fn counterexample_silent_unhook_watchdog_requires_missed_physical_key_and_cooldown() {
    // No physical keyboard evidence at all (e.g. only mouse activity) -> never reinstall.
    assert!(!should_reinstall_silently_unhooked(0, 50_000, 1_000, 0));
    // Raw keyboard event arrived while the hook was still serving keys -> hook is alive.
    assert!(!should_reinstall_silently_unhooked(
        49_000, 50_000, 48_900, 0
    ));
    // Raw key within the race tolerance of the hook callback -> still alive (delivery order).
    assert!(!should_reinstall_silently_unhooked(
        49_000, 50_000, 48_900, 0
    ));
    assert!(!should_reinstall_silently_unhooked(
        49_000, 50_000, 48_800, 0
    ));
    // Cooldown not yet elapsed -> defer.
    assert!(!should_reinstall_silently_unhooked(
        49_000, 50_000, 47_000, 45_000
    ));
    // Physical key arrived clearly after the last hook callback and cooldown elapsed -> repair.
    assert!(should_reinstall_silently_unhooked(
        49_000, 50_000, 47_000, 30_000
    ));
}

#[test]
fn counterexample_raw_input_filter_ignores_mouse_injected_and_overrun_packets() {
    // Physical keyboard make/break on the keyboard usage page counts as evidence.
    assert!(is_physical_keyboard_raw_input(RIM_TYPEKEYBOARD.0, 0x41, 0));
    assert!(is_physical_keyboard_raw_input(
        RIM_TYPEKEYBOARD.0,
        0x41,
        0x01
    ));
    // Mouse packets (dwType == 0) never count as keyboard activity.
    assert!(!is_physical_keyboard_raw_input(0, 0, 0));
    // Injected keystrokes (LLKHF_INJECTED = 0x10), e.g. our own Ctrl+V synthesis, are ignored.
    assert!(!is_physical_keyboard_raw_input(
        RIM_TYPEKEYBOARD.0,
        0x56,
        0x10
    ));
    // Overrun sentinel make code (0xFF) and empty vkey are ignored.
    assert!(!is_physical_keyboard_raw_input(
        RIM_TYPEKEYBOARD.0,
        0x41,
        0xFF
    ));
    assert!(!is_physical_keyboard_raw_input(RIM_TYPEKEYBOARD.0, 0, 0));
}

#[test]
fn counterexample_issue69_win32_send_input_preserves_held_ctrl_shift_for_repeated_queue_taps() {
    let held = HeldModifierKeys {
        left_ctrl: true,
        left_shift: true,
        ..HeldModifierKeys::default()
    };
    let inputs = build_paste_inputs_for_state(PasteShortcut::PrimaryV, held);
    assert_eq!(inputs.len(), 4);
    // SAFETY: `build_paste_inputs_for_state` initializes every `INPUT` entry as `INPUT_KEYBOARD`.
    unsafe {
        assert_eq!(inputs[0].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert_eq!(inputs[1].Anonymous.ki.wVk, VK_V);
        assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
        assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
        assert_eq!(inputs[2].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        assert_eq!(inputs[3].Anonymous.ki.wVk, VK_LSHIFT);
        assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
        for inp in &inputs {
            assert_ne!(
                inp.Anonymous.ki.wVk, VK_LCONTROL,
                "held LCONTROL must never be released by SendInput while user keeps Ctrl+Shift held"
            );
        }
    }
}
