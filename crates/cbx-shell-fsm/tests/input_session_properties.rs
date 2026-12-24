//! Property tests for the input-session invariants under random event sequences.
//!
//! 1. Hidden: nobody takes input and passive capture is off; capture and focus are released
//!    before the window hides.
//! 2. A captured key is delivered at most once.
//! 3. Results and effects from an older session never act.
//! 4. While composing, no key, replay or paste is issued.
//! 5. Delivery keeps receipt order; replays never exceed the cap; a failed activation drops the
//!    whole queue.
//! 6. A sensitive paste only goes to a target the platform confirmed.
//! 7. A paste is only injected after the foreground restore result for the same session.

use std::collections::{HashMap, HashSet};

use cbx_domain::{ForegroundWindowToken, PassivePanelKeyEvent, ShortcutAction};
use cbx_shell_fsm::{
    CancelReason, InputEffect, InputEvent, InputPhase, InputSession, PasteKind, REPLAY_QUEUE_CAP,
    SessionId, SessionPolicy, SummonKind,
};
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};

/// Event template; `stale` picks an older session instead of the current one.
#[derive(Debug, Clone, Copy)]
enum Op {
    Summon(bool, bool),
    Shown(bool),
    ShowFailed(bool),
    Hide,
    OwnFocus(bool, bool),
    Key(bool, u8),
    Promote,
    ActivationFailed(bool),
    ImeStarted,
    ImeEnded,
    Yield,
    Paste(bool, bool),
    ForegroundRestored(bool, bool),
    Cancel,
}

fn arb_stale() -> impl Strategy<Value = bool> {
    prop::bool::weighted(0.15)
}

fn arb_op() -> impl Strategy<Value = Op> {
    prop_oneof![
        2 => (any::<bool>(), any::<bool>()).prop_map(|(a, b)| Op::Summon(a, b)),
        3 => arb_stale().prop_map(Op::Shown),
        1 => arb_stale().prop_map(Op::ShowFailed),
        2 => Just(Op::Hide),
        4 => (arb_stale(), any::<bool>()).prop_map(|(a, b)| Op::OwnFocus(a, b)),
        6 => (arb_stale(), 0u8..6).prop_map(|(a, k)| Op::Key(a, k)),
        2 => Just(Op::Promote),
        1 => arb_stale().prop_map(Op::ActivationFailed),
        1 => Just(Op::ImeStarted),
        1 => Just(Op::ImeEnded),
        1 => Just(Op::Yield),
        1 => (any::<bool>(), any::<bool>()).prop_map(|(a, b)| Op::Paste(a, b)),
        2 => (arb_stale(), any::<bool>()).prop_map(|(a, b)| Op::ForegroundRestored(a, b)),
        1 => Just(Op::Cancel),
    ]
}

fn key_for(k: u8) -> PassivePanelKeyEvent {
    match k {
        0 => PassivePanelKeyEvent::Action(ShortcutAction::SelectNext),
        1 => PassivePanelKeyEvent::Action(ShortcutAction::SelectPrev),
        2 => PassivePanelKeyEvent::Action(ShortcutAction::NextFilterTab),
        3 => PassivePanelKeyEvent::TypeToSearch('a'),
        4 => PassivePanelKeyEvent::TypeToSearch('é'),
        _ => PassivePanelKeyEvent::TypeToSearch('中'),
    }
}

fn materialize(op: Op, session: &InputSession) -> (InputEvent, bool) {
    let cur = session.current_session();
    let pick = |stale: bool| -> (SessionId, bool) {
        if stale && cur > 1 {
            (cur - 1, true)
        } else {
            (cur, false)
        }
    };
    match op {
        Op::Summon(passive, anchored) => (
            InputEvent::Summon {
                kind: if passive {
                    SummonKind::Passive
                } else {
                    SummonKind::Active
                },
                anchor: anchored.then_some(ForegroundWindowToken(7)),
            },
            false,
        ),
        Op::Shown(stale) => {
            let (session, s) = pick(stale);
            (InputEvent::Shown { session }, s)
        }
        Op::ShowFailed(stale) => {
            let (session, s) = pick(stale);
            (InputEvent::ShowFailed { session }, s)
        }
        Op::Hide => (InputEvent::Hide, false),
        Op::OwnFocus(stale, gained) => {
            let (session, s) = pick(stale);
            (InputEvent::OwnFocus { session, gained }, s)
        }
        Op::Key(stale, k) => {
            let (session, s) = pick(stale);
            (
                InputEvent::PassiveKey {
                    session,
                    key: key_for(k),
                },
                s,
            )
        }
        Op::Promote => (InputEvent::Promote, false),
        Op::ActivationFailed(stale) => {
            let (session, s) = pick(stale);
            (InputEvent::ActivationFailed { session }, s)
        }
        Op::ImeStarted => (InputEvent::ImeStarted, false),
        Op::ImeEnded => (InputEvent::ImeEnded, false),
        Op::Yield => (InputEvent::Yield, false),
        Op::Paste(sensitive, keep_visible) => (
            InputEvent::Paste {
                kind: if sensitive {
                    PasteKind::Sensitive
                } else {
                    PasteKind::Regular
                },
                keep_visible,
            },
            false,
        ),
        Op::ForegroundRestored(stale, confirmed) => {
            let (session, s) = pick(stale);
            (InputEvent::ForegroundRestored { session, confirmed }, s)
        }
        Op::Cancel => (InputEvent::Cancel(CancelReason::SessionLocked), false),
    }
}

const fn effect_session(fx: &InputEffect) -> Option<SessionId> {
    match fx {
        InputEffect::Show { session, .. }
        | InputEffect::ArmPassiveCapture { session }
        | InputEffect::RouteToPanel { session, .. }
        | InputEffect::FocusSearch { session }
        | InputEffect::RequestActivation { session }
        | InputEffect::ReplayKeys { session, .. }
        | InputEffect::ReleaseFocus { session, .. }
        | InputEffect::Hide { session }
        | InputEffect::RequestPaste { session, .. } => Some(*session),
        InputEffect::AbortPaste { .. }
        | InputEffect::DisarmPassiveCapture
        | InputEffect::ClickActivation { .. } => None,
    }
}

/// Cross-step bookkeeping for the invariants.
#[derive(Default)]
struct Ledger {
    delivered: HashSet<u64>,
    last_delivered: u64,
    /// Receipt sequence numbers handed out so far (one per admitted key).
    minted: u64,
    /// Keys received up to this sequence number were queued when an activation failed.
    dropped_through: u64,
}

fn check_step(
    before: &InputSession,
    after: &InputSession,
    event: InputEvent,
    stale: bool,
    fx: &[InputEffect],
    ledger: &mut Ledger,
) -> Result<(), TestCaseError> {
    // 1. Hidden means no input owner and capture off, with release ordered before hide.
    if !after.is_visible() {
        prop_assert!(!after.is_capture_armed(), "hidden with capture armed");
        prop_assert!(!after.panel_owns_input(), "hidden while owning input");
    }
    if let Some(hide_at) = fx
        .iter()
        .position(|e| matches!(e, InputEffect::Hide { .. }))
    {
        prop_assert!(
            !fx[hide_at..].iter().any(|e| matches!(
                e,
                InputEffect::DisarmPassiveCapture | InputEffect::ReleaseFocus { .. }
            )),
            "input released after hide: {fx:?}"
        );
    }

    // 3. Stale results change nothing; fresh effects carry the current session id.
    if stale {
        prop_assert!(fx.is_empty(), "stale {event:?} produced {fx:?}");
        prop_assert_eq!(before, after);
    }
    for e in fx {
        if let Some(session) = effect_session(e) {
            prop_assert!(
                after.admits(session),
                "effect {e:?} not admitted after step"
            );
        }
    }

    // 4. Composition blocks delivery and paste.
    if matches!(before.phase(), InputPhase::Composing { .. }) {
        prop_assert!(
            !fx.iter().any(|e| matches!(
                e,
                InputEffect::RouteToPanel { .. }
                    | InputEffect::ReplayKeys { .. }
                    | InputEffect::RequestPaste { .. }
            )),
            "delivery while composing: {fx:?}"
        );
    }

    for e in fx {
        match e {
            // 2 + 5. At most once, in receipt order, within the cap.
            InputEffect::RouteToPanel { stroke, .. } => {
                prop_assert!(ledger.delivered.insert(stroke.seq), "key delivered twice");
                prop_assert!(stroke.seq > ledger.last_delivered, "key reordered");
                ledger.last_delivered = stroke.seq;
            }
            InputEffect::ReplayKeys { strokes, .. } => {
                prop_assert!(!strokes.is_empty());
                prop_assert!(strokes.len() <= REPLAY_QUEUE_CAP);
                for stroke in strokes {
                    prop_assert!(
                        stroke.seq > ledger.dropped_through,
                        "key from a failed activation replayed"
                    );
                    prop_assert!(ledger.delivered.insert(stroke.seq), "key delivered twice");
                    prop_assert!(stroke.seq > ledger.last_delivered, "key reordered");
                    ledger.last_delivered = stroke.seq;
                }
            }
            // 6 + 7. Paste only after the restore result for the same session.
            InputEffect::RequestPaste { session, kind, .. } => {
                let InputEvent::ForegroundRestored {
                    session: answered,
                    confirmed,
                } = event
                else {
                    return Err(TestCaseError::fail(format!(
                        "paste injected on {event:?} without a restore result"
                    )));
                };
                prop_assert_eq!(answered, *session);
                prop_assert!(
                    matches!(before.phase(), InputPhase::Restoring { session: s, .. } if s == *session),
                    "paste injected outside a pending hand-off"
                );
                if *kind == PasteKind::Sensitive {
                    prop_assert!(confirmed, "sensitive paste to an unconfirmed target");
                }
            }
            _ => {}
        }
    }
    if let InputEvent::ActivationFailed { session } = event
        && before.admits(session)
        && matches!(before.phase(), InputPhase::Activating { .. })
    {
        ledger.dropped_through = ledger.minted;
    }
    Ok(())
}

fn run_policy(policy: SessionPolicy) {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 1024,
        ..ProptestConfig::default()
    });
    let outcome = runner.run(&proptest::collection::vec(arb_op(), 1..=160), |ops| {
        let mut session = InputSession::new(policy);
        let mut ledger = Ledger::default();
        for op in ops {
            let (event, stale) = materialize(op, &session);
            let before = session.clone();
            if let InputEvent::PassiveKey { session: id, .. } = event
                && before.admits(id)
            {
                ledger.minted += 1;
            }
            let fx = session.step(event);
            check_step(&before, &session, event, stale, &fx, &mut ledger)?;
        }
        Ok(())
    });
    assert!(
        outcome.is_ok(),
        "input session invariant failed: {outcome:?}"
    );
}

#[test]
fn property_input_session_invariants_hold_with_passive_capture_and_native_replay() {
    run_policy(SessionPolicy {
        passive_overlay: true,
        native_key_replay: true,
    });
}

#[test]
fn property_input_session_invariants_hold_with_passive_capture_and_literal_insert() {
    run_policy(SessionPolicy {
        passive_overlay: true,
        native_key_replay: false,
    });
}

#[test]
fn property_input_session_invariants_hold_without_passive_capture() {
    run_policy(SessionPolicy {
        passive_overlay: false,
        native_key_replay: false,
    });
}

#[test]
fn property_replay_queue_is_capped_and_keeps_the_first_keys() {
    let mut machine = InputSession::new(SessionPolicy {
        passive_overlay: true,
        native_key_replay: true,
    });
    let _ = machine.step(InputEvent::Summon {
        kind: SummonKind::Passive,
        anchor: None,
    });
    let session = machine.current_session();
    let _ = machine.step(InputEvent::Shown { session });
    let mut received = HashMap::new();
    for i in 0..(REPLAY_QUEUE_CAP + 10) {
        let ch = char::from_u32(0x4e00 + u32::try_from(i).unwrap_or(0)).unwrap_or('x');
        let _ = received.insert(i, ch);
        let _ = machine.step(InputEvent::PassiveKey {
            session,
            key: PassivePanelKeyEvent::TypeToSearch(ch),
        });
    }
    let fx = machine.step(InputEvent::OwnFocus {
        session,
        gained: true,
    });
    let replayed: Vec<_> = fx
        .iter()
        .filter_map(|e| match e {
            InputEffect::ReplayKeys { strokes, .. } => Some(strokes.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(replayed.len(), REPLAY_QUEUE_CAP);
    for (i, stroke) in replayed.iter().enumerate() {
        assert_eq!(
            Some(&stroke.key),
            received
                .get(&i)
                .map(|ch| PassivePanelKeyEvent::TypeToSearch(*ch))
                .as_ref()
        );
    }
}
