//! Deterministic fake-clock and reorderable-event harness coupling [`InputSession`] and
//! [`ShellFocusPolicy`].
//!
//! Verifies that delayed and reversed callbacks from an older summon session A (window shown,
//! activation, IME start/end, paste restore, focus timeout, animation completion) never hide
//! session B, leak keys, replay A's keys, or paste into A's target.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use cbx_domain::{ForegroundWindowToken, PassivePanelKeyEvent, ShortcutAction};
use cbx_shell_fsm::{
    FocusEffect, FocusInput, FocusPolicyCaps, FocusSurface, InputEffect, InputEvent, InputPhase,
    InputSession, KeyStroke, PanelExemptions, PanelStage, PasteKind, SessionId, SessionPolicy,
    ShellFocusPolicy, SummonKind,
};
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};

/// Monotonic fake clock backed by an anchor `Instant` plus simulated milliseconds.
#[derive(Debug, Clone, Copy)]
struct FakeClock {
    origin: Instant,
    now_ms: u64,
}

impl FakeClock {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            now_ms: 0,
        }
    }

    fn now(&self) -> Instant {
        self.origin + Duration::from_millis(self.now_ms)
    }

    fn advance(&mut self, delta_ms: u64) -> Instant {
        self.now_ms = self.now_ms.saturating_add(delta_ms);
        self.now()
    }
}

/// Platform/async callbacks that may arrive late or out of order across summons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaleCallback {
    WindowShown(SessionId),
    OwnFocus { session: SessionId, gained: bool },
    ActivationFailed(SessionId),
    ImeStarted(SessionId),
    ImeEnded(SessionId),
    ForegroundRestored { session: SessionId, confirmed: bool },
    FocusWakeTimer { armed_at: Instant },
}

/// Coupled executor harness mirroring `ShellController` + `input_executor` without OS I/O.
struct CoupledHarness {
    clock: FakeClock,
    input: InputSession,
    focus: ShellFocusPolicy,
    armed_wake: Option<Instant>,
    visible: bool,
    routed_strokes: Vec<(SessionId, KeyStroke)>,
    paste_dispatches: Vec<(SessionId, Option<ForegroundWindowToken>, PasteKind)>,
    paste_aborts: Vec<(SessionId, PasteKind)>,
    dismiss_count: usize,
    stale_queue: Vec<StaleCallback>,
    trace: Vec<String>,
}

impl CoupledHarness {
    fn new(policy: SessionPolicy) -> Self {
        let clock = FakeClock::new();
        let focus = ShellFocusPolicy::new(
            FocusPolicyCaps {
                strict_os_foreground_focus: true,
                passive_key_hook: policy.passive_capture,
            },
            clock.now(),
        );
        Self {
            clock,
            input: InputSession::new(policy),
            focus,
            armed_wake: None,
            visible: false,
            routed_strokes: Vec::new(),
            paste_dispatches: Vec::new(),
            paste_aborts: Vec::new(),
            dismiss_count: 0,
            stale_queue: Vec::new(),
            trace: Vec::new(),
        }
    }

    fn summon(&mut self, kind: SummonKind, anchor: Option<ForegroundWindowToken>) -> SessionId {
        let fx = self.input.step(InputEvent::Summon { kind, anchor });
        let session = self.input.current_session();
        self.visible = self.input.is_visible();
        self.apply_input_effects(fx);
        let focused = kind == SummonKind::Active;
        self.step_focus(FocusInput::PanelOpened {
            mode: self.input.panel_focus_mode(),
            has_anchor: anchor.is_some(),
            focused,
        });
        self.step_focus(FocusInput::Foreground {
            own_process: focused,
            anchor_in_front: !focused && anchor.is_some(),
        });
        self.trace.push(format!(
            "t={}ms summon(s={session}, kind={kind:?}, anchor={anchor:?})",
            self.clock.now_ms
        ));
        session
    }

    fn hide(&mut self) {
        let fx = self.input.step(InputEvent::Hide);
        self.apply_input_effects(fx);
        self.visible = self.input.is_visible();
        self.step_focus(FocusInput::PanelHidden);
        self.trace.push(format!("t={}ms hide", self.clock.now_ms));
    }

    fn advance_clock_and_fire_due_wakes(&mut self, delta_ms: u64) {
        let target =
            self.clock.origin + Duration::from_millis(self.clock.now_ms.saturating_add(delta_ms));
        while let Some(due) = self.armed_wake {
            if due > target {
                break;
            }
            let due_ms = due.saturating_duration_since(self.clock.origin).as_millis() as u64;
            self.clock.now_ms = self.clock.now_ms.max(due_ms);
            self.armed_wake = None;
            self.step_focus(FocusInput::Tick);
        }
        let target_ms = target
            .saturating_duration_since(self.clock.origin)
            .as_millis() as u64;
        self.clock.now_ms = self.clock.now_ms.max(target_ms);
    }

    fn deliver_input(&mut self, event: InputEvent) -> Vec<InputEffect> {
        let before_mode = (self.input.panel_focus_mode(), self.input.anchor().is_some());
        let fx = self.input.step(event);
        self.apply_input_effects(fx.clone());
        self.visible = self.input.is_visible();
        let after_mode = (self.input.panel_focus_mode(), self.input.anchor().is_some());
        if after_mode != before_mode {
            self.step_focus(FocusInput::Mode {
                mode: after_mode.0,
                has_anchor: after_mode.1,
            });
        }
        self.trace.push(format!(
            "t={}ms input({event:?}) -> {fx:?}",
            self.clock.now_ms
        ));
        fx
    }

    fn deliver_callback(&mut self, cb: StaleCallback) {
        match cb {
            StaleCallback::WindowShown(session) => {
                let _ = self.deliver_input(InputEvent::Shown { session });
            }
            StaleCallback::OwnFocus { session, gained } => {
                let _ = self.deliver_input(InputEvent::OwnFocus { session, gained });
            }
            StaleCallback::ActivationFailed(session) => {
                let _ = self.deliver_input(InputEvent::ActivationFailed { session });
            }
            StaleCallback::ImeStarted(session) => {
                let _ = self.deliver_input(InputEvent::ImeStarted { session });
            }
            StaleCallback::ImeEnded(session) => {
                let _ = self.deliver_input(InputEvent::ImeEnded { session });
            }
            StaleCallback::ForegroundRestored { session, confirmed } => {
                let _ = self.deliver_input(InputEvent::ForegroundRestored { session, confirmed });
            }
            StaleCallback::FocusWakeTimer { armed_at } => {
                // Only fire when this timer matches the currently armed wake deadline.
                if self.armed_wake == Some(armed_at) {
                    self.armed_wake = None;
                    self.step_focus(FocusInput::Tick);
                } else {
                    self.trace.push(format!(
                        "t={}ms ignored_stale_focus_wake",
                        self.clock.now_ms
                    ));
                }
            }
        }
    }

    fn step_focus(&mut self, input: FocusInput) {
        let now = self.clock.now();
        let effects = self.focus.step(now, input);
        for eff in effects {
            match eff {
                FocusEffect::WakeAt(at) => {
                    self.armed_wake = Some(at);
                }
                FocusEffect::CancelWake => {
                    self.armed_wake = None;
                }
                FocusEffect::DismissPanel => {
                    self.dismiss_count += 1;
                    let fx = self.input.step(InputEvent::Hide);
                    self.apply_input_effects(fx);
                    self.visible = self.input.is_visible();
                }
                FocusEffect::YieldToBystander => {
                    let fx = self.input.step(InputEvent::Yield);
                    self.apply_input_effects(fx);
                }
                FocusEffect::PromoteToActiveInput | FocusEffect::PromoteHoverExpanded => {
                    let fx = self.input.step(InputEvent::Promote);
                    self.apply_input_effects(fx);
                }
                FocusEffect::CollapseHoverExpanded
                | FocusEffect::PanelFocused
                | FocusEffect::DismissTransientPopovers
                | FocusEffect::CloseTrayMenu
                | FocusEffect::CloseContextMenu => {}
            }
        }
    }

    fn apply_input_effects(&mut self, effects: Vec<InputEffect>) {
        for eff in effects {
            match eff {
                InputEffect::RouteToPanel { session, stroke } => {
                    self.routed_strokes.push((session, stroke));
                }
                InputEffect::RequestPaste {
                    session,
                    target,
                    kind,
                } => {
                    self.paste_dispatches.push((session, target, kind));
                }
                InputEffect::AbortPaste { session, kind } => {
                    self.paste_aborts.push((session, kind));
                }
                InputEffect::RequestActivation { .. } => {
                    self.step_focus(FocusInput::ActivationRequested);
                }
                _ => {}
            }
        }
    }
}

#[test]
fn counterexample_summon_a_hide_summon_b_reversed_stale_events_preserve_b() {
    let mut h = CoupledHarness::new(SessionPolicy {
        passive_capture: true,
        foreground_window_capture: true,
    });

    let anchor_a = Some(ForegroundWindowToken(1001));
    let anchor_b = Some(ForegroundWindowToken(2002));

    // 1. Summon A, buffer a pre-show key 'a', arm a focus blur deadline, then hide A before A's
    //    asynchronous presentation/activation/IME/paste callbacks settle.
    let session_a = h.summon(SummonKind::Passive, anchor_a);
    let _ = h.deliver_input(InputEvent::PassiveKey {
        session: session_a,
        key: PassivePanelKeyEvent::TypeToSearch('a'),
    });
    h.clock.advance(25);
    h.step_focus(FocusInput::Stage(PanelStage::default()));
    h.step_focus(FocusInput::Exemptions(PanelExemptions::default()));
    // Trigger an A-era wake timer via focus loss and capture the stale timer handle.
    h.step_focus(FocusInput::Foreground {
        own_process: false,
        anchor_in_front: false,
    });
    let stale_wake_a = h.armed_wake.unwrap_or_else(|| h.clock.now());
    let stale_a_events = vec![
        StaleCallback::WindowShown(session_a),
        StaleCallback::OwnFocus {
            session: session_a,
            gained: true,
        },
        StaleCallback::ImeStarted(session_a),
        StaleCallback::ImeEnded(session_a),
        StaleCallback::OwnFocus {
            session: session_a,
            gained: false,
        },
        StaleCallback::ActivationFailed(session_a),
        StaleCallback::ForegroundRestored {
            session: session_a,
            confirmed: true,
        },
        StaleCallback::FocusWakeTimer {
            armed_at: stale_wake_a,
        },
    ];
    h.hide();

    // 2. Summon B, confirm B shown, type 'b' into B.
    h.clock.advance(10);
    let session_b = h.summon(SummonKind::Passive, anchor_b);
    assert_ne!(session_a, session_b);
    let _ = h.deliver_input(InputEvent::Shown { session: session_b });
    let _ = h.deliver_input(InputEvent::PassiveKey {
        session: session_b,
        key: PassivePanelKeyEvent::TypeToSearch('b'),
    });
    assert_eq!(h.input.phase(), InputPhase::Passive { session: session_b });
    assert!(h.input.is_capture_armed());
    assert!(h.visible);
    let dismiss_before = h.dismiss_count;

    // 3. Deliver all of A's delayed callbacks in REVERSE order while advancing the fake clock.
    for cb in stale_a_events.into_iter().rev() {
        h.clock.advance(15);
        h.deliver_callback(cb);
    }

    // 4. Assertions: B never hid, never lost passive capture, never replayed A's 'a', never
    //    pasted to A, and retained B's exact keystroke and anchor.
    assert!(
        h.visible,
        "B must stay visible after reversed stale A callbacks; trace:\n{}",
        h.trace.join("\n")
    );
    assert_eq!(
        h.dismiss_count, dismiss_before,
        "stale A must not dismiss B"
    );
    assert_eq!(h.input.phase(), InputPhase::Passive { session: session_b });
    assert_eq!(h.input.anchor(), anchor_b);
    assert!(
        h.input.is_capture_armed(),
        "B must keep passive capture armed so keys never leak to external apps"
    );
    assert_eq!(
        h.routed_strokes.len(),
        1,
        "A's pre-show key 'a' must never replay into B"
    );
    assert_eq!(h.routed_strokes[0].0, session_b);
    assert_eq!(
        h.routed_strokes[0].1.key,
        PassivePanelKeyEvent::TypeToSearch('b')
    );
    assert!(
        h.paste_dispatches.is_empty(),
        "stale A restore must never dispatch paste"
    );
}

#[test]
fn counterexample_stale_ime_flag_from_previous_session_never_leaks_into_new_session() {
    let mut h = CoupledHarness::new(SessionPolicy {
        passive_capture: true,
        foreground_window_capture: true,
    });

    // Session A sets IME started during Activating before ever settling, then is superseded by B.
    let session_a = h.summon(SummonKind::Active, Some(ForegroundWindowToken(11)));
    let _ = h.deliver_input(InputEvent::Shown { session: session_a });
    let _ = h.deliver_input(InputEvent::ImeStarted { session: session_a });

    let session_b = h.summon(SummonKind::Active, Some(ForegroundWindowToken(22)));
    let _ = h.deliver_input(InputEvent::Shown { session: session_b });
    let _ = h.deliver_input(InputEvent::OwnFocus {
        session: session_b,
        gained: true,
    });

    assert_eq!(
        h.input.phase(),
        InputPhase::Editing { session: session_b },
        "previous session's uncommitted IME flag must never leak into B"
    );
}

#[test]
fn counterexample_sensitive_paste_aborts_on_unconfirmed_or_stale_restore() {
    let mut h = CoupledHarness::new(SessionPolicy {
        passive_capture: true,
        foreground_window_capture: true,
    });

    let anchor_a = Some(ForegroundWindowToken(301));
    let session_a = h.summon(SummonKind::Passive, anchor_a);
    let _ = h.deliver_input(InputEvent::Shown { session: session_a });
    let _ = h.deliver_input(InputEvent::Paste {
        kind: PasteKind::Sensitive,
        keep_visible: false,
    });
    // Unconfirmed foreground restore must abort sensitive paste.
    let _ = h.deliver_input(InputEvent::ForegroundRestored {
        session: session_a,
        confirmed: false,
    });
    assert!(h.paste_dispatches.is_empty());
    assert_eq!(h.paste_aborts, vec![(session_a, PasteKind::Sensitive)]);

    // Stale confirmed restore after B is summoned must also never dispatch paste.
    let session_b = h.summon(SummonKind::Passive, Some(ForegroundWindowToken(402)));
    let _ = h.deliver_input(InputEvent::Shown { session: session_b });
    let _ = h.deliver_input(InputEvent::ForegroundRestored {
        session: session_a,
        confirmed: true,
    });
    assert!(h.paste_dispatches.is_empty());
    assert_eq!(h.input.phase(), InputPhase::Passive { session: session_b });
}

#[derive(Debug, Clone, Copy)]
enum SimStep {
    AdvanceMs(u16),
    Summon { kind: u8, anchor: u8 },
    Hide,
    ShowCurrent,
    QueueStaleShown,
    QueueStaleFocus(bool),
    QueueStaleActivationFailed,
    QueueStaleIme(bool),
    QueueStaleRestore(bool),
    QueueStaleWake,
    FlushStaleReversed,
    TypeKey(u8),
    Promote,
    CurrentFocus(bool),
    CurrentIme(bool),
    Paste { sensitive: bool, keep_visible: bool },
    ConfirmRestore(bool),
    SurfaceActive(bool),
}

fn arb_sim_step() -> impl Strategy<Value = SimStep> {
    prop_oneof![
        3 => (1u16..=400).prop_map(SimStep::AdvanceMs),
        3 => (0u8..3, 0u8..4).prop_map(|(kind, anchor)| SimStep::Summon { kind, anchor }),
        2 => Just(SimStep::Hide),
        3 => Just(SimStep::ShowCurrent),
        2 => Just(SimStep::QueueStaleShown),
        2 => any::<bool>().prop_map(SimStep::QueueStaleFocus),
        1 => Just(SimStep::QueueStaleActivationFailed),
        2 => any::<bool>().prop_map(SimStep::QueueStaleIme),
        2 => any::<bool>().prop_map(SimStep::QueueStaleRestore),
        1 => Just(SimStep::QueueStaleWake),
        3 => Just(SimStep::FlushStaleReversed),
        4 => (0u8..6).prop_map(SimStep::TypeKey),
        2 => Just(SimStep::Promote),
        2 => any::<bool>().prop_map(SimStep::CurrentFocus),
        1 => any::<bool>().prop_map(SimStep::CurrentIme),
        1 => (any::<bool>(), any::<bool>()).prop_map(|(s, k)| SimStep::Paste {
            sensitive: s,
            keep_visible: k,
        }),
        2 => any::<bool>().prop_map(SimStep::ConfirmRestore),
        1 => any::<bool>().prop_map(SimStep::SurfaceActive),
    ]
}

#[test]
fn property_coupled_session_and_focus_policy_under_fake_clock_and_reordered_stale_delivery() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 512,
        ..ProptestConfig::default()
    });
    let outcome = runner.run(
        &(
            any::<bool>(),
            any::<bool>(),
            proptest::collection::vec(arb_sim_step(), 1..=96),
        ),
        |(passive_capture, foreground_window_capture, steps)| {
            let mut h = CoupledHarness::new(SessionPolicy {
                passive_capture,
                foreground_window_capture,
            });
            let mut seen_seqs: HashSet<u64> = HashSet::new();

            for step in steps {
                let cur = h.input.current_session();
                match step {
                    SimStep::AdvanceMs(dt) => {
                        h.advance_clock_and_fire_due_wakes(u64::from(dt));
                    }
                    SimStep::Summon { kind, anchor } => {
                        let k = match kind {
                            0 => SummonKind::Passive,
                            1 => SummonKind::Hover,
                            _ => SummonKind::Active,
                        };
                        let tok = (anchor > 0).then(|| ForegroundWindowToken(isize::from(anchor)));
                        let _ = h.summon(k, tok);
                    }
                    SimStep::Hide => h.hide(),
                    SimStep::ShowCurrent => {
                        if cur > 0 {
                            let _ = h.deliver_input(InputEvent::Shown { session: cur });
                        }
                    }
                    SimStep::QueueStaleShown => {
                        if cur > 0 {
                            h.stale_queue.push(StaleCallback::WindowShown(cur));
                        }
                    }
                    SimStep::QueueStaleFocus(gained) => {
                        if cur > 0 {
                            h.stale_queue.push(StaleCallback::OwnFocus {
                                session: cur,
                                gained,
                            });
                        }
                    }
                    SimStep::QueueStaleActivationFailed => {
                        if cur > 0 {
                            h.stale_queue.push(StaleCallback::ActivationFailed(cur));
                        }
                    }
                    SimStep::QueueStaleIme(started) => {
                        if cur > 0 {
                            h.stale_queue.push(if started {
                                StaleCallback::ImeStarted(cur)
                            } else {
                                StaleCallback::ImeEnded(cur)
                            });
                        }
                    }
                    SimStep::QueueStaleRestore(confirmed) => {
                        if cur > 0 {
                            h.stale_queue.push(StaleCallback::ForegroundRestored {
                                session: cur,
                                confirmed,
                            });
                        }
                    }
                    SimStep::QueueStaleWake => {
                        if let Some(at) = h.armed_wake {
                            h.stale_queue
                                .push(StaleCallback::FocusWakeTimer { armed_at: at });
                        }
                    }
                    SimStep::FlushStaleReversed => {
                        let queued = std::mem::take(&mut h.stale_queue);
                        for cb in queued.into_iter().rev() {
                            let before_session = h.input.current_session();
                            let before_phase = h.input.phase();
                            let before_visible = h.visible;
                            let is_strictly_older = match cb {
                                StaleCallback::WindowShown(s)
                                | StaleCallback::OwnFocus { session: s, .. }
                                | StaleCallback::ActivationFailed(s)
                                | StaleCallback::ImeStarted(s)
                                | StaleCallback::ImeEnded(s)
                                | StaleCallback::ForegroundRestored { session: s, .. } => {
                                    s < before_session
                                }
                                StaleCallback::FocusWakeTimer { armed_at } => {
                                    h.armed_wake != Some(armed_at)
                                }
                            };
                            let paste_before = h.paste_dispatches.len();
                            let stroke_before = h.routed_strokes.len();
                            h.deliver_callback(cb);
                            if is_strictly_older {
                                prop_assert_eq!(
                                    h.input.phase(),
                                    before_phase,
                                    "stale callback {:?} mutated phase",
                                    cb
                                );
                                prop_assert_eq!(
                                    h.visible,
                                    before_visible,
                                    "stale callback {:?} changed visibility",
                                    cb
                                );
                                prop_assert_eq!(
                                    h.paste_dispatches.len(),
                                    paste_before,
                                    "stale callback {:?} dispatched paste",
                                    cb
                                );
                                prop_assert_eq!(
                                    h.routed_strokes.len(),
                                    stroke_before,
                                    "stale callback {:?} replayed strokes",
                                    cb
                                );
                            }
                        }
                    }
                    SimStep::TypeKey(k) => {
                        if cur > 0 {
                            let key = match k {
                                0 => PassivePanelKeyEvent::TypeToSearch('x'),
                                1 => PassivePanelKeyEvent::Action(ShortcutAction::SelectNext),
                                2 => PassivePanelKeyEvent::Action(ShortcutAction::SelectPrev),
                                3 => PassivePanelKeyEvent::TextInputHandoff,
                                4 => PassivePanelKeyEvent::TextInputSettled,
                                _ => PassivePanelKeyEvent::TypeToSearch('z'),
                            };
                            let _ = h.deliver_input(InputEvent::PassiveKey { session: cur, key });
                        }
                    }
                    SimStep::Promote => {
                        let _ = h.deliver_input(InputEvent::Promote);
                    }
                    SimStep::CurrentFocus(gained) => {
                        if cur > 0 {
                            let _ = h.deliver_input(InputEvent::OwnFocus {
                                session: cur,
                                gained,
                            });
                        }
                    }
                    SimStep::CurrentIme(started) => {
                        if cur > 0 {
                            let _ = h.deliver_input(if started {
                                InputEvent::ImeStarted { session: cur }
                            } else {
                                InputEvent::ImeEnded { session: cur }
                            });
                        }
                    }
                    SimStep::Paste {
                        sensitive,
                        keep_visible,
                    } => {
                        let _ = h.deliver_input(InputEvent::Paste {
                            kind: if sensitive {
                                PasteKind::Sensitive
                            } else {
                                PasteKind::Regular
                            },
                            keep_visible,
                        });
                    }
                    SimStep::ConfirmRestore(confirmed) => {
                        if cur > 0 {
                            let _ = h.deliver_input(InputEvent::ForegroundRestored {
                                session: cur,
                                confirmed,
                            });
                        }
                    }
                    SimStep::SurfaceActive(active) => {
                        h.step_focus(FocusInput::SurfaceActivation {
                            surface: FocusSurface::MainPanel,
                            active,
                        });
                    }
                }

                // Core invariants checked after every step:
                // 1. Every routed keystroke belongs to a unique sequence number.
                for &(_, stroke) in &h.routed_strokes {
                    seen_seqs.insert(stroke.seq);
                }
                prop_assert_eq!(seen_seqs.len(), h.routed_strokes.len(), "duplicate stroke");
                // 2. Hidden panel never holds passive capture or input ownership.
                if !h.input.is_visible() {
                    prop_assert!(!h.input.is_capture_armed(), "hidden with capture armed");
                    prop_assert!(!h.input.panel_owns_input(), "hidden while owning input");
                }
                // 3. Sensitive paste never targets `None`.
                for &(_, target, kind) in &h.paste_dispatches {
                    if kind == PasteKind::Sensitive {
                        prop_assert!(
                            target.is_some(),
                            "sensitive paste dispatched without target"
                        );
                    }
                }
            }
            Ok(())
        },
    );
    assert!(
        outcome.is_ok(),
        "coupled reorder harness failed: {outcome:?}"
    );
}
