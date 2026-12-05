use cbx_model::{ClipItemId, WindowBlurBehavior};
use cbx_shell_fsm::{
    ActiveOverlay, ExpandReason, FocusLayer, PanelLayoutMode, ShellEffect, ShellEvent, ShellFsm,
    ShellState,
};
use proptest::prelude::*;

fn arb_blur() -> impl Strategy<Value = WindowBlurBehavior> {
    prop_oneof![
        Just(WindowBlurBehavior::AutoHide),
        Just(WindowBlurBehavior::DockRightCapsule),
    ]
}

fn arb_mode() -> impl Strategy<Value = PanelLayoutMode> {
    prop_oneof![
        Just(PanelLayoutMode::DualPane),
        Just(PanelLayoutMode::SlimSingleColumn),
        Just(PanelLayoutMode::Settings),
    ]
}

fn arb_event() -> impl Strategy<Value = ShellEvent> {
    prop_oneof![
        (arb_mode(), arb_blur()).prop_map(|(default_mode, blur_behavior)| {
            ShellEvent::ToggleHotkeyPressed {
                default_mode,
                blur_behavior,
            }
        }),
        arb_mode().prop_map(|default_mode| ShellEvent::CapsuleHoverTriggered { default_mode }),
        arb_mode().prop_map(|default_mode| ShellEvent::CapsuleClicked { default_mode }),
        arb_blur().prop_map(|blur_behavior| ShellEvent::PointerLeftPanel { blur_behavior }),
        arb_blur().prop_map(|blur_behavior| ShellEvent::WindowDeactivated { blur_behavior }),
        arb_blur().prop_map(|blur_behavior| ShellEvent::OutsideClick { blur_behavior }),
        (1i64..=10).prop_map(|id| ShellEvent::RightClickCard(ClipItemId(id))),
        Just(ShellEvent::RequestQuickClearConfirm),
        Just(ShellEvent::DismissOverlay),
        Just(ShellEvent::ToggleLock),
        arb_mode().prop_map(ShellEvent::SwitchLayoutMode),
        Just(ShellEvent::FocusSearchInput),
        Just(ShellEvent::ClickBlankArea),
        arb_blur().prop_map(|blur_behavior| ShellEvent::EscapePressed { blur_behavior }),
        arb_blur().prop_map(|blur_behavior| ShellEvent::CommitPaste { blur_behavior }),
    ]
}

fn arb_initial_state() -> impl Strategy<Value = ShellState> {
    prop_oneof![
        Just(ShellState::Hidden),
        Just(ShellState::Capsule),
        (
            arb_mode(),
            any::<bool>(),
            prop_oneof![
                Just(None),
                Just(Some(ActiveOverlay::ConfirmQuickClear)),
                Just(Some(ActiveOverlay::CardContextMenu(ClipItemId(1)))),
            ],
        )
            .prop_map(|(mode, locked, overlay)| ShellState::Panel {
                mode,
                expand_reason: ExpandReason::Hotkey,
                locked,
                overlay,
            }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// INV-01 + INV-02: Across arbitrary 120-step event sequences and initial states:
    /// 1. Overlay presence is always bi-directionally synchronized with `FocusLayer::OverlayMenu`.
    /// 2. Hidden/Capsule states always keep focus rooted at `FocusLayer::PanelHost`.
    /// 3. `CommitPaste` in Hidden/Capsule never triggers an illegal transition.
    /// 4. `confirm_quick_clear()` only emits `ExecuteQuickClearHistory` when `ConfirmQuickClear` is active.
    /// 5. Repeated Escape presses always converge to `Hidden` or `Capsule` within <= 4 presses.
    #[test]
    fn shell_fsm_preserves_overlay_focus_and_escape_convergence(
        initial in arb_initial_state(),
        events in prop::collection::vec((arb_event(), any::<bool>()), 1..120),
        final_blur in arb_blur(),
    ) {
        let mut fsm = ShellFsm::new(initial);

        let check_invariants = |fsm: &ShellFsm| -> Result<(), TestCaseError> {
            match fsm.state() {
                ShellState::Hidden | ShellState::Capsule => {
                    prop_assert_eq!(fsm.focus_layer(), FocusLayer::PanelHost);
                }
                ShellState::Panel { overlay: Some(_), .. } => {
                    prop_assert_eq!(fsm.focus_layer(), FocusLayer::OverlayMenu);
                }
                ShellState::Panel { overlay: None, .. } => {
                    prop_assert_ne!(fsm.focus_layer(), FocusLayer::OverlayMenu);
                }
            }
            Ok(())
        };

        check_invariants(&fsm)?;

        for (ev, try_confirm) in events {
            let prev_state = fsm.state().clone();
            let effects = fsm.handle(ev);

            // INV-02C: CommitPaste outside Panel must be a no-op.
            if matches!(ev, ShellEvent::CommitPaste { .. })
                && matches!(prev_state, ShellState::Hidden | ShellState::Capsule)
            {
                prop_assert!(effects.is_empty());
                prop_assert_eq!(fsm.state(), &prev_state);
            }

            // Locked panel must stay open on deactivation / outside click.
            if matches!(
                ev,
                ShellEvent::WindowDeactivated { .. } | ShellEvent::OutsideClick { .. }
            ) && matches!(prev_state, ShellState::Panel { locked: true, .. })
            {
                let stayed_panel = matches!(fsm.state(), ShellState::Panel { .. });
                prop_assert!(stayed_panel);
            }

            check_invariants(&fsm)?;

            if try_confirm {
                let was_quick_clear = matches!(
                    fsm.state(),
                    ShellState::Panel {
                        overlay: Some(ActiveOverlay::ConfirmQuickClear),
                        ..
                    }
                );
                let confirm_effects = fsm.confirm_quick_clear();
                let executed = confirm_effects
                    .iter()
                    .any(|e| matches!(e, ShellEffect::ExecuteQuickClearHistory));
                prop_assert_eq!(executed, was_quick_clear);
                check_invariants(&fsm)?;
            }
        }

        // Escape convergence: at most 4 presses must collapse any open panel/overlay/input layer.
        for _ in 0..4 {
            let _ = fsm.handle(ShellEvent::EscapePressed {
                blur_behavior: final_blur,
            });
            check_invariants(&fsm)?;
        }
        prop_assert!(matches!(
            fsm.state(),
            ShellState::Hidden | ShellState::Capsule
        ));
    }
}
