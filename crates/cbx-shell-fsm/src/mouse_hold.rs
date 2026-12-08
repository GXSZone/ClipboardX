//! Zero-hook stationary mouse-button hold state machine summoning the panel near the cursor
//! only when the configured button is held steady past the duration threshold, avoiding
//! false triggers during normal clicks (closing browser tabs) or middle-drag canvas panning.

/// Logical pixel movement tolerance before a mouse-button press is classified as panning/dragging.
pub const MOUSE_HOLD_MAX_DRIFT_LOGICAL_PX: f32 = 8.0;

/// Decision emitted by [`MouseHoldTriggerFsm::tick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseHoldOutcome {
    Idle,
    Holding,
    SummonAtCursor { cursor_x: i32, cursor_y: i32 },
}

/// Pure-functional state machine tracking stationary mouse-button hold gestures.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MouseHoldTriggerFsm {
    anchor: Option<(i32, i32, u64)>,
    cancelled_until_release: bool,
    fired_until_release: bool,
}

impl MouseHoldTriggerFsm {
    pub const fn new() -> Self {
        Self {
            anchor: None,
            cancelled_until_release: false,
            fired_until_release: false,
        }
    }

    pub fn reset(&mut self) {
        self.anchor = None;
        self.cancelled_until_release = false;
        self.fired_until_release = false;
    }

    /// Evaluates a poll sample at `now_ms`.
    ///
    /// - `button_down`: physical button state of the configured trigger button.
    /// - `other_buttons_or_panel_active`: `true` when left/right buttons are pressed or the panel
    ///   itself is already open and focused (prevents re-triggering while interacting with the panel).
    /// - `cursor_pos`: current physical cursor position `(x, y)`.
    /// - `threshold_ms`: required stationary hold duration (clamped to `150..=1500ms`).
    /// - `display_scale`: target monitor DPI scale factor (`>= 1.0`).
    pub fn tick(
        &mut self,
        button_down: bool,
        other_buttons_or_panel_active: bool,
        cursor_pos: Option<(i32, i32)>,
        now_ms: u64,
        threshold_ms: u64,
        display_scale: f32,
    ) -> MouseHoldOutcome {
        if !button_down {
            self.reset();
            return MouseHoldOutcome::Idle;
        }

        if self.cancelled_until_release || self.fired_until_release {
            return MouseHoldOutcome::Idle;
        }

        if other_buttons_or_panel_active {
            self.cancelled_until_release = true;
            self.anchor = None;
            return MouseHoldOutcome::Idle;
        }

        let Some((cx, cy)) = cursor_pos else {
            self.cancelled_until_release = true;
            return MouseHoldOutcome::Idle;
        };

        let clamped_threshold = threshold_ms.clamp(150, 1_500);
        let safe_scale = if display_scale.is_finite() {
            display_scale.max(1.0)
        } else {
            1.0
        };
        let max_drift_phys = (MOUSE_HOLD_MAX_DRIFT_LOGICAL_PX * safe_scale).round() as i64;
        let max_drift_sq = max_drift_phys * max_drift_phys;

        match self.anchor {
            None => {
                self.anchor = Some((cx, cy, now_ms));
                MouseHoldOutcome::Holding
            }
            Some((ax, ay, started_ms)) => {
                let dx = i64::from(cx) - i64::from(ax);
                let dy = i64::from(cy) - i64::from(ay);
                if dx * dx + dy * dy > max_drift_sq {
                    // User is panning a canvas or auto-scrolling; cancel until button release.
                    self.cancelled_until_release = true;
                    self.anchor = None;
                    return MouseHoldOutcome::Idle;
                }
                if now_ms.saturating_sub(started_ms) >= clamped_threshold {
                    self.fired_until_release = true;
                    self.anchor = None;
                    MouseHoldOutcome::SummonAtCursor {
                        cursor_x: cx,
                        cursor_y: cy,
                    }
                } else {
                    MouseHoldOutcome::Holding
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stationary_hold_fires_once_while_short_click_and_canvas_pan_never_misfire() {
        let mut fsm = MouseHoldTriggerFsm::new();
        // 1. Short click (< 320ms) closes a browser tab without summoning.
        assert_eq!(
            fsm.tick(true, false, Some((500, 500)), 1_000, 320, 1.0),
            MouseHoldOutcome::Holding
        );
        assert_eq!(
            fsm.tick(true, false, Some((502, 501)), 1_180, 320, 1.0),
            MouseHoldOutcome::Holding
        );
        assert_eq!(
            fsm.tick(false, false, Some((502, 501)), 1_200, 320, 1.0),
            MouseHoldOutcome::Idle
        );

        // 2. Middle-drag canvas pan (> 8px drift) cancels until button release.
        assert_eq!(
            fsm.tick(true, false, Some((500, 500)), 2_000, 320, 1.0),
            MouseHoldOutcome::Holding
        );
        assert_eq!(
            fsm.tick(true, false, Some((525, 500)), 2_100, 320, 1.0),
            MouseHoldOutcome::Idle
        );
        assert_eq!(
            fsm.tick(true, false, Some((525, 500)), 2_500, 320, 1.0),
            MouseHoldOutcome::Idle
        );
        assert_eq!(
            fsm.tick(false, false, Some((525, 500)), 2_550, 320, 1.0),
            MouseHoldOutcome::Idle
        );

        // 3. Stationary hold past threshold fires once and waits for release before re-arming.
        assert_eq!(
            fsm.tick(true, false, Some((600, 400)), 3_000, 320, 1.5),
            MouseHoldOutcome::Holding
        );
        assert_eq!(
            fsm.tick(true, false, Some((604, 403)), 3_325, 320, 1.5),
            MouseHoldOutcome::SummonAtCursor {
                cursor_x: 604,
                cursor_y: 403,
            }
        );
        assert_eq!(
            fsm.tick(true, false, Some((604, 403)), 3_600, 320, 1.5),
            MouseHoldOutcome::Idle
        );
    }
}
