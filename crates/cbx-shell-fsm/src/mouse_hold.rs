//! Event-driven stationary mouse-button hold state machine summoning the panel near the cursor
//! only when the configured button is held steady past the duration threshold, avoiding
//! false triggers during normal clicks (closing browser tabs) or middle-drag canvas panning.

use std::time::{Duration, Instant};

/// Logical pixel movement tolerance before a mouse-button press is classified as panning/dragging.
pub const MOUSE_HOLD_MAX_DRIFT_LOGICAL_PX: f32 = 8.0;

/// Minimum allowed mouse-hold summon threshold in milliseconds.
pub const MOUSE_HOLD_MIN_THRESHOLD_MS: u64 = 150;

/// Maximum allowed mouse-hold summon threshold in milliseconds.
pub const MOUSE_HOLD_MAX_THRESHOLD_MS: u64 = 1_500;

/// Decision emitted by [`MouseHoldTriggerFsm::deadline`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseHoldOutcome {
    Idle,
    SummonAtCursor { cursor_x: i32, cursor_y: i32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PendingHold {
    anchor_x: i32,
    anchor_y: i32,
    deadline: Instant,
    max_drift_sq: i64,
}

/// Pure-functional event-driven state machine tracking stationary mouse-button hold gestures.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MouseHoldTriggerFsm {
    pending: Option<PendingHold>,
    cancelled_until_release: bool,
    fired_until_release: bool,
}

impl MouseHoldTriggerFsm {
    pub const fn new() -> Self {
        Self {
            pending: None,
            cancelled_until_release: false,
            fired_until_release: false,
        }
    }

    pub fn reset(&mut self) {
        self.pending = None;
        self.cancelled_until_release = false;
        self.fired_until_release = false;
    }

    /// Returns `true` while a stationary hold gesture is armed and awaiting its deadline.
    pub const fn is_holding(&self) -> bool {
        self.pending.is_some()
    }

    /// Returns the instant at which the active hold gesture should fire, if any.
    pub const fn pending_deadline(&self) -> Option<Instant> {
        match self.pending {
            Some(p) => Some(p.deadline),
            None => None,
        }
    }

    /// Records the configured trigger button being pressed at `pos` and `at`.
    /// Returns the deadline instant when armed, or `None` when blocked by panel/other-button state.
    pub fn pressed(
        &mut self,
        pos: (i32, i32),
        at: Instant,
        threshold_ms: u64,
        display_scale: f32,
        other_buttons_or_panel_active: bool,
    ) -> Option<Instant> {
        if self.cancelled_until_release || self.fired_until_release {
            return None;
        }
        if other_buttons_or_panel_active {
            self.cancelled_until_release = true;
            self.pending = None;
            return None;
        }
        let clamped_ms =
            threshold_ms.clamp(MOUSE_HOLD_MIN_THRESHOLD_MS, MOUSE_HOLD_MAX_THRESHOLD_MS);
        let safe_scale = if display_scale.is_finite() {
            display_scale.max(1.0)
        } else {
            1.0
        };
        let max_drift_phys = (MOUSE_HOLD_MAX_DRIFT_LOGICAL_PX * safe_scale).round() as i64;
        let deadline = at + Duration::from_millis(clamped_ms);
        self.pending = Some(PendingHold {
            anchor_x: pos.0,
            anchor_y: pos.1,
            deadline,
            max_drift_sq: max_drift_phys * max_drift_phys,
        });
        Some(deadline)
    }

    /// Checks a pointer position sample during a pending hold; cancels until release if drift
    /// exceeds the scaled threshold. Returns `true` when the gesture was cancelled.
    pub fn moved(&mut self, pos: (i32, i32)) -> bool {
        let Some(pending) = self.pending else {
            return false;
        };
        let dx = i64::from(pos.0) - i64::from(pending.anchor_x);
        let dy = i64::from(pos.1) - i64::from(pending.anchor_y);
        if dx * dx + dy * dy > pending.max_drift_sq {
            self.cancelled_until_release = true;
            self.pending = None;
            return true;
        }
        false
    }

    /// Cancels an in-flight hold (for example another mouse button pressed or the panel opened)
    /// until the trigger button is released.
    pub fn cancel(&mut self) {
        if self.pending.take().is_some() {
            self.cancelled_until_release = true;
        }
    }

    /// Records the trigger button release, clearing pending, cancelled, and fired locks.
    pub fn released(&mut self) {
        self.reset();
    }

    /// Evaluates the armed hold when its one-shot deadline fires at `at`.
    pub fn deadline(
        &mut self,
        at: Instant,
        cursor_now: Option<(i32, i32)>,
        other_buttons_or_panel_active: bool,
    ) -> MouseHoldOutcome {
        let Some(pending) = self.pending else {
            return MouseHoldOutcome::Idle;
        };
        if other_buttons_or_panel_active {
            self.cancelled_until_release = true;
            self.pending = None;
            return MouseHoldOutcome::Idle;
        }
        let Some((cx, cy)) = cursor_now else {
            self.cancelled_until_release = true;
            self.pending = None;
            return MouseHoldOutcome::Idle;
        };
        let dx = i64::from(cx) - i64::from(pending.anchor_x);
        let dy = i64::from(cy) - i64::from(pending.anchor_y);
        if dx * dx + dy * dy > pending.max_drift_sq {
            self.cancelled_until_release = true;
            self.pending = None;
            return MouseHoldOutcome::Idle;
        }
        if at < pending.deadline {
            return MouseHoldOutcome::Idle;
        }
        self.fired_until_release = true;
        self.pending = None;
        MouseHoldOutcome::SummonAtCursor {
            cursor_x: cx,
            cursor_y: cy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stationary_hold_fires_once_while_short_click_and_canvas_pan_never_misfire() {
        let base = Instant::now();
        let mut fsm = MouseHoldTriggerFsm::new();

        // 1. Short click (< 320ms) releases before the deadline without summoning.
        let due = fsm.pressed((500, 500), base, 320, 1.0, false);
        assert_eq!(due, Some(base + Duration::from_millis(320)));
        assert!(fsm.is_holding());
        assert!(!fsm.moved((502, 501)));
        fsm.released();
        assert!(!fsm.is_holding());
        assert_eq!(
            fsm.deadline(base + Duration::from_millis(400), Some((502, 501)), false),
            MouseHoldOutcome::Idle
        );

        // 2. Middle-drag canvas pan (> 8px drift) cancels until release, even if cursor returns.
        let t2 = base + Duration::from_secs(2);
        assert!(fsm.pressed((500, 500), t2, 320, 1.0, false).is_some());
        assert!(fsm.moved((525, 500)));
        assert!(!fsm.is_holding());
        assert_eq!(
            fsm.deadline(t2 + Duration::from_millis(400), Some((500, 500)), false),
            MouseHoldOutcome::Idle
        );
        fsm.released();

        // 3. Stationary hold past threshold fires once and waits for release before re-arming.
        let t3 = base + Duration::from_secs(3);
        let due3 = fsm.pressed((600, 400), t3, 320, 1.5, false);
        assert_eq!(due3, Some(t3 + Duration::from_millis(320)));
        assert_eq!(
            fsm.deadline(t3 + Duration::from_millis(325), Some((604, 403)), false),
            MouseHoldOutcome::SummonAtCursor {
                cursor_x: 604,
                cursor_y: 403,
            }
        );
        assert!(
            fsm.pressed((604, 403), t3 + Duration::from_millis(400), 320, 1.5, false)
                .is_none()
        );
        fsm.released();
        assert!(
            fsm.pressed((604, 403), t3 + Duration::from_millis(500), 320, 1.5, false)
                .is_some()
        );
    }

    #[test]
    fn counterexample_other_button_press_cancels_pending_hold_until_release() {
        let base = Instant::now();
        let mut fsm = MouseHoldTriggerFsm::new();
        assert!(fsm.pressed((100, 100), base, 250, 1.0, false).is_some());
        fsm.cancel();
        assert_eq!(fsm.pending_deadline(), None);
        assert_eq!(
            fsm.deadline(base + Duration::from_millis(300), Some((100, 100)), false),
            MouseHoldOutcome::Idle
        );
        fsm.released();
        assert!(
            fsm.pressed(
                (100, 100),
                base + Duration::from_millis(350),
                250,
                1.0,
                false
            )
            .is_some()
        );
    }

    #[test]
    fn property_threshold_always_clamps_to_safe_bounds_and_drift_respects_scale() {
        let base = Instant::now();
        for raw_ms in [0u64, 10, 149, 150, 320, 1500, 9999] {
            for scale in [0.5f32, 1.0, 1.5, 2.0, f32::NAN] {
                let mut fsm = MouseHoldTriggerFsm::new();
                let due = fsm
                    .pressed((1000, 1000), base, raw_ms, scale, false)
                    .unwrap_or(base);
                let delta = due.duration_since(base).as_millis() as u64;
                assert!(
                    (MOUSE_HOLD_MIN_THRESHOLD_MS..=MOUSE_HOLD_MAX_THRESHOLD_MS).contains(&delta)
                );
                let eff_scale = if scale.is_finite() {
                    scale.max(1.0)
                } else {
                    1.0
                };
                let allowed = (MOUSE_HOLD_MAX_DRIFT_LOGICAL_PX * eff_scale).round() as i32;
                assert!(!fsm.moved((1000 + allowed, 1000)));
                assert!(fsm.moved((1000 + allowed + 1, 1000)));
            }
        }
    }

    #[test]
    fn property_out_and_back_drift_excursion_always_cancels_before_deadline() {
        let base = Instant::now();
        for scale in [1.0f32, 1.25, 1.5, 2.0] {
            let max_px = (MOUSE_HOLD_MAX_DRIFT_LOGICAL_PX * scale).round() as i32;
            for (dx, dy) in [
                (max_px + 1, 0),
                (-(max_px + 1), 0),
                (0, max_px + 1),
                (0, -(max_px + 1)),
                (max_px, max_px),
            ] {
                let mut fsm = MouseHoldTriggerFsm::new();
                let anchor = (800, 600);
                let due = fsm
                    .pressed(anchor, base, 300, scale, false)
                    .expect("hold must arm");
                assert!(fsm.moved((anchor.0 + dx, anchor.1 + dy)));
                assert_eq!(fsm.pending_deadline(), None);
                // Returning to the exact anchor before deadline must never resurrect the hold.
                assert!(!fsm.moved(anchor));
                assert_eq!(
                    fsm.deadline(due + Duration::from_millis(5), Some(anchor), false),
                    MouseHoldOutcome::Idle
                );
            }
        }
    }
}
