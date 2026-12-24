use cbx_domain::{ForegroundWindowToken, PassivePanelKeyEvent, ShortcutAction};

use super::*;

const POLICY: SessionPolicy = SessionPolicy {
    passive_capture: true,
};
const ANCHOR: ForegroundWindowToken = ForegroundWindowToken(0x42);

fn shown_passive() -> InputSession {
    let mut s = InputSession::new(POLICY);
    let _ = s.step(InputEvent::Summon {
        kind: SummonKind::Passive,
        anchor: Some(ANCHOR),
    });
    let session = s.current_session();
    let _ = s.step(InputEvent::Shown { session });
    assert_eq!(s.phase(), InputPhase::Passive { session });
    s
}

fn key(s: &mut InputSession, key: PassivePanelKeyEvent) -> Vec<InputEffect> {
    let session = s.current_session();
    s.step(InputEvent::PassiveKey {
        session,
        key,
        native_replay: true,
    })
}

fn replayed_chars(fx: &[InputEffect]) -> Vec<PassivePanelKeyEvent> {
    fx.iter()
        .filter_map(|e| match e {
            InputEffect::ReplayKeys { strokes, .. } => Some(strokes.iter().map(|s| s.key)),
            _ => None,
        })
        .flatten()
        .collect()
}

#[test]
fn counterexample_every_key_typed_before_activation_is_replayed_in_order() {
    let mut s = shown_passive();
    let first = key(&mut s, PassivePanelKeyEvent::TypeToSearch('a'));
    assert!(
        !first.contains(&InputEffect::DisarmPassiveCapture),
        "capture stays armed until the window reports focus, or keys leak to the external app"
    );
    assert!(s.is_capture_armed());
    assert!(first.contains(&InputEffect::RequestActivation {
        session: s.current_session()
    }));
    let _ = key(&mut s, PassivePanelKeyEvent::TypeToSearch('b'));
    let _ = key(
        &mut s,
        PassivePanelKeyEvent::Action(ShortcutAction::SelectNext),
    );
    let _ = key(&mut s, PassivePanelKeyEvent::TypeToSearch('c'));
    let session = s.current_session();
    let fx = s.step(InputEvent::OwnFocus {
        session,
        gained: true,
    });
    assert_eq!(
        fx.last(),
        Some(&InputEffect::DisarmPassiveCapture),
        "replay must be issued before capture stops so later keys queue behind it"
    );
    assert!(!s.is_capture_armed());
    assert_eq!(
        replayed_chars(&fx),
        vec![
            PassivePanelKeyEvent::TypeToSearch('a'),
            PassivePanelKeyEvent::TypeToSearch('b'),
            PassivePanelKeyEvent::Action(ShortcutAction::SelectNext),
            PassivePanelKeyEvent::TypeToSearch('c'),
        ],
        "keys typed while activation is pending must all arrive, in order"
    );
    assert_eq!(s.phase(), InputPhase::Editing { session });
}

#[test]
fn counterexample_hide_hands_input_back_before_the_window_hides() {
    let mut passive = shown_passive();
    let session = passive.current_session();
    assert_eq!(
        passive.step(InputEvent::Hide),
        vec![
            InputEffect::DisarmPassiveCapture,
            InputEffect::Hide { session }
        ]
    );
    assert!(!passive.is_capture_armed());

    let mut editing = shown_passive();
    let _ = editing.step(InputEvent::Promote);
    let session = editing.current_session();
    let _ = editing.step(InputEvent::OwnFocus {
        session,
        gained: true,
    });
    assert_eq!(
        editing.step(InputEvent::Hide),
        vec![
            InputEffect::ReleaseFocus {
                session,
                target: Some(ANCHOR)
            },
            InputEffect::Hide { session }
        ]
    );
    assert_eq!(editing.phase(), InputPhase::Dormant);
}

#[test]
fn counterexample_resummon_while_hiding_supersedes_the_pending_hide() {
    let mut s = shown_passive();
    let old = s.current_session();
    let _ = s.step(InputEvent::Hide);
    let fx = s.step(InputEvent::Summon {
        kind: SummonKind::Passive,
        anchor: Some(ANCHOR),
    });
    let new = s.current_session();
    assert_ne!(old, new);
    assert!(
        !s.admits(old),
        "the old hide must not run after a re-summon"
    );
    assert!(fx.contains(&InputEffect::Show {
        session: new,
        activate: false
    }));
    assert!(s.is_capture_armed());
}

#[test]
fn counterexample_keys_captured_before_the_window_shows_are_not_lost() {
    let mut s = InputSession::new(POLICY);
    let _ = s.step(InputEvent::Summon {
        kind: SummonKind::Passive,
        anchor: Some(ANCHOR),
    });
    let session = s.current_session();
    let _ = key(
        &mut s,
        PassivePanelKeyEvent::Action(ShortcutAction::SelectNext),
    );
    let fx = s.step(InputEvent::Shown { session });
    assert!(matches!(
        fx.as_slice(),
        [InputEffect::RouteToPanel { stroke, .. }]
            if stroke.key == PassivePanelKeyEvent::Action(ShortcutAction::SelectNext)
    ));
}

#[test]
fn counterexample_activation_failure_drops_the_whole_replay_queue() {
    let mut s = shown_passive();
    let _ = key(&mut s, PassivePanelKeyEvent::TypeToSearch('x'));
    let _ = key(&mut s, PassivePanelKeyEvent::TypeToSearch('y'));
    let session = s.current_session();
    let fx = s.step(InputEvent::ActivationFailed { session });
    assert!(fx.contains(&InputEffect::ClickActivation { activates: false }));
    assert!(
        s.is_capture_armed(),
        "capture never dropped while activation was pending"
    );
    assert_eq!(s.phase(), InputPhase::Passive { session });
    let later = s.step(InputEvent::OwnFocus {
        session,
        gained: true,
    });
    assert!(replayed_chars(&later).is_empty());
}

#[test]
fn counterexample_sensitive_paste_never_lands_on_an_unconfirmed_target() {
    let mut no_anchor = InputSession::new(POLICY);
    let _ = no_anchor.step(InputEvent::Summon {
        kind: SummonKind::Passive,
        anchor: None,
    });
    let session = no_anchor.current_session();
    let _ = no_anchor.step(InputEvent::Shown { session });
    assert_eq!(
        no_anchor.step(InputEvent::Paste {
            kind: PasteKind::Sensitive,
            keep_visible: false
        }),
        vec![InputEffect::AbortPaste {
            session,
            kind: PasteKind::Sensitive
        }]
    );

    let mut s = shown_passive();
    let session = s.current_session();
    let _ = s.step(InputEvent::Paste {
        kind: PasteKind::Sensitive,
        keep_visible: false,
    });
    assert_eq!(
        s.step(InputEvent::ForegroundRestored {
            session,
            confirmed: false
        }),
        vec![InputEffect::AbortPaste {
            session,
            kind: PasteKind::Sensitive
        }]
    );
}

#[test]
fn composition_blocks_keys_paste_and_summon() {
    let mut s = shown_passive();
    let _ = s.step(InputEvent::Promote);
    let session = s.current_session();
    let _ = s.step(InputEvent::OwnFocus {
        session,
        gained: true,
    });
    let _ = s.step(InputEvent::ImeStarted);
    assert_eq!(s.phase(), InputPhase::Composing { session });
    assert!(key(&mut s, PassivePanelKeyEvent::TypeToSearch('n')).is_empty());
    assert!(
        s.step(InputEvent::Paste {
            kind: PasteKind::Regular,
            keep_visible: false
        })
        .is_empty()
    );
    assert!(
        s.step(InputEvent::Summon {
            kind: SummonKind::Passive,
            anchor: None
        })
        .is_empty()
    );
    let _ = s.step(InputEvent::ImeEnded);
    assert_eq!(s.phase(), InputPhase::Editing { session });
}

#[test]
fn pinned_paste_keeps_the_panel_as_a_bystander() {
    let mut s = shown_passive();
    let session = s.current_session();
    let fx = s.step(InputEvent::Paste {
        kind: PasteKind::Regular,
        keep_visible: true,
    });
    assert!(!fx.contains(&InputEffect::Hide { session }));
    let done = s.step(InputEvent::ForegroundRestored {
        session,
        confirmed: true,
    });
    assert!(done.contains(&InputEffect::RequestPaste {
        session,
        target: ANCHOR,
        kind: PasteKind::Regular
    }));
    assert_eq!(s.phase(), InputPhase::Bystander { session });
    assert!(s.is_visible());
}

#[test]
fn platforms_without_passive_capture_show_passively_without_arming() {
    let mut s = InputSession::new(SessionPolicy {
        passive_capture: false,
    });
    let fx = s.step(InputEvent::Summon {
        kind: SummonKind::Passive,
        anchor: Some(ANCHOR),
    });
    let session = s.current_session();
    assert!(!fx.contains(&InputEffect::ArmPassiveCapture { session }));
    assert!(fx.contains(&InputEffect::Show {
        session,
        activate: false
    }));
    let _ = s.step(InputEvent::Shown { session });
    assert_eq!(s.phase(), InputPhase::Passive { session });
    // The window may hold OS focus here; that does not change the summon kind.
    let _ = s.step(InputEvent::OwnFocus {
        session,
        gained: true,
    });
    assert_eq!(s.phase(), InputPhase::Passive { session });
    let _ = s.step(InputEvent::Promote);
    assert_eq!(s.phase(), InputPhase::Activating { session });
}

#[test]
fn focus_mode_follows_the_phase() {
    use crate::policy::PanelFocusMode;

    let mut s = shown_passive();
    assert_eq!(s.panel_focus_mode(), PanelFocusMode::PassiveOverlay);
    let _ = s.step(InputEvent::Promote);
    assert_eq!(s.panel_focus_mode(), PanelFocusMode::ActiveInput);
    let _ = s.step(InputEvent::Yield);
    assert_eq!(s.panel_focus_mode(), PanelFocusMode::PinnedBystander);
    let _ = s.step(InputEvent::Hide);
    assert_eq!(s.panel_focus_mode(), PanelFocusMode::PassiveOverlay);
    let _ = s.step(InputEvent::Summon {
        kind: SummonKind::Active,
        anchor: None,
    });
    assert_eq!(s.panel_focus_mode(), PanelFocusMode::ActiveInput);
}
