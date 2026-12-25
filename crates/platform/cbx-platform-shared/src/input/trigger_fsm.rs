//! Pure state machine driving `Toggle`, `HoldToPeek`, and `SmartHybrid` window visibility.

use std::time::Instant;

use cbx_domain::HotkeyTriggerMode;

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

    pub fn on_hotkey_pressed(&mut self, mode: HotkeyTriggerMode, now: Instant) -> TriggerOutcome {
        if self.visible {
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

    pub fn on_hotkey_release_event(
        &mut self,
        mode: HotkeyTriggerMode,
        main_key_held: bool,
        modifier_held: bool,
        hold_threshold_ms: u64,
        now: Instant,
    ) -> TriggerOutcome {
        self.on_modifier_tick(mode, main_key_held || modifier_held, hold_threshold_ms, now)
    }

    pub fn on_modifier_tick(
        &mut self,
        mode: HotkeyTriggerMode,
        modifier_still_held: bool,
        hold_threshold_ms: u64,
        now: Instant,
    ) -> TriggerOutcome {
        if !self.visible || !self.hold_session_active || modifier_still_held {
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
                    self.visible = false;
                    self.pressed_at = None;
                    TriggerOutcome::Hide
                } else {
                    TriggerOutcome::None
                }
            }
        }
    }

    pub fn mark_hidden(&mut self) {
        self.visible = false;
        self.pressed_at = None;
        self.hold_session_active = false;
    }

    pub fn mark_shown(&mut self) {
        self.visible = true;
    }

    /// Disarms any active `HoldToPeek` / `SmartHybrid` modifier-release auto-hide session once the
    /// user explicitly interacts with the summoned panel via keyboard or pointer.
    pub fn mark_interacted(&mut self) {
        self.hold_session_active = false;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn counterexample_slow_380ms_win_v_chord_stays_open_and_user_interaction_disarms_hold_hide() {
        let default_threshold = cbx_domain::AppConfig::DEFAULT_HOLD_THRESHOLD_MS;
        let t0 = Instant::now();

        let mut slow_tap = HotkeyTriggerStateMachine::new();
        assert_eq!(
            slow_tap.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t0),
            TriggerOutcome::Show
        );
        assert_eq!(
            slow_tap.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                false,
                default_threshold,
                t0 + Duration::from_millis(380),
            ),
            TriggerOutcome::None
        );
        assert!(slow_tap.is_visible());

        let mut interacted = HotkeyTriggerStateMachine::new();
        assert_eq!(
            interacted.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t0),
            TriggerOutcome::Show
        );
        interacted.mark_interacted();
        assert!(!interacted.needs_modifier_polling());
        assert_eq!(
            interacted.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                false,
                default_threshold,
                t0 + Duration::from_millis(700),
            ),
            TriggerOutcome::None
        );
        assert!(interacted.is_visible());

        let mut peek = HotkeyTriggerStateMachine::new();
        assert_eq!(
            peek.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t0),
            TriggerOutcome::Show
        );
        assert_eq!(
            peek.on_modifier_tick(
                HotkeyTriggerMode::SmartHybrid,
                false,
                default_threshold,
                t0 + Duration::from_millis(620),
            ),
            TriggerOutcome::Hide
        );
        assert!(!peek.is_visible());
    }

    #[test]
    fn property_hotkey_trigger_fsm_smart_hybrid_monotonic_across_durations_and_interaction_states()
    {
        let t0 = Instant::now();
        for threshold_ms in [250_u64, 500, 800] {
            for interacted in [false, true] {
                for held_ms in (0_u64..=1100).step_by(50) {
                    let mut sm = HotkeyTriggerStateMachine::new();
                    assert_eq!(
                        sm.on_hotkey_pressed(HotkeyTriggerMode::SmartHybrid, t0),
                        TriggerOutcome::Show
                    );
                    if interacted {
                        sm.mark_interacted();
                    }
                    let outcome = sm.on_modifier_tick(
                        HotkeyTriggerMode::SmartHybrid,
                        false,
                        threshold_ms,
                        t0 + Duration::from_millis(held_ms),
                    );
                    let expected_hide = !interacted && held_ms >= threshold_ms;
                    assert_eq!(
                        outcome,
                        if expected_hide {
                            TriggerOutcome::Hide
                        } else {
                            TriggerOutcome::None
                        }
                    );
                    assert_eq!(sm.is_visible(), !expected_hide);
                }
            }
        }
    }

    #[test]
    fn property_hotkey_trigger_main_or_modifier_release_order_and_single_trigger_while_held() {
        let t0 = Instant::now();
        for mode in [
            HotkeyTriggerMode::HoldToPeek,
            HotkeyTriggerMode::SmartHybrid,
        ] {
            for main_released_first in [true, false] {
                let mut sm = HotkeyTriggerStateMachine::new();
                assert_eq!(sm.on_hotkey_pressed(mode, t0), TriggerOutcome::Show);
                for repeat_ms in [50_u64, 150, 300] {
                    assert_eq!(
                        sm.on_hotkey_pressed(mode, t0 + Duration::from_millis(repeat_ms)),
                        TriggerOutcome::None
                    );
                }
                let (mid_main, mid_mod) = if main_released_first {
                    (false, true)
                } else {
                    (true, false)
                };
                assert_eq!(
                    sm.on_hotkey_release_event(
                        mode,
                        mid_main,
                        mid_mod,
                        500,
                        t0 + Duration::from_millis(600),
                    ),
                    TriggerOutcome::None
                );
                assert!(sm.is_visible());
                assert!(sm.needs_modifier_polling());

                assert_eq!(
                    sm.on_hotkey_release_event(
                        mode,
                        false,
                        false,
                        500,
                        t0 + Duration::from_millis(650),
                    ),
                    TriggerOutcome::Hide
                );
                assert!(!sm.is_visible());
                assert!(!sm.needs_modifier_polling());
            }
        }
    }
}
