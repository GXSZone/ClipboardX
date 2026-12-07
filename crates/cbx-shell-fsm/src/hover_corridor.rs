//! Safe Hover Triangle ("hover aim corridor") geometry, cross-gap popup bridge policy,
//! self-healing tray registration backoff, and fullscreen docked-capsule coordination.

use std::time::{Duration, Instant};

use cbx_model::{HoverPopupPlacement, WindowBlurBehavior};

/// Debounce delay (milliseconds) before opening a cold hover preview popup.
pub const HOVER_OPEN_DEBOUNCE_MS: u64 = 180;

/// Coalescing interval (milliseconds) while scrubbing across rows with an already-open preview popup.
pub const HOVER_SCRUB_COALESCE_MS: u64 = 28;

/// Cross-gap grace window (milliseconds) keeping the hover preview popup open while the pointer
/// travels across the narrow gap between the main list and the external preview card.
pub const HOVER_BRIDGE_GRACE_MS: u64 = 140;

/// Progressive retry schedule (seconds) when tray icon registration fails during early OS login
/// before the desktop notification area finishes initializing.
pub const TRAY_RETRY_BACKOFF_SECS: &[u64] = &[1, 2, 5, 10, 10, 10];

/// Vertical tolerance (physical pixels at 1x) added to the preview card's facing corners.
const CORRIDOR_EDGE_PAD_PX: f32 = 16.0;

/// Horizontal back-offset behind the anchor so tiny pointer jitters never exit vertex `A`.
const ANCHOR_BACK_PAD_PX: f32 = 6.0;

/// Maximum duration (milliseconds) to hold a deferred row switch if the pointer pauses in the corridor.
const CORRIDOR_DWELL_TIMEOUT_MS: u64 = 180;

/// Minimum horizontal motion component (pixels) toward the card required to enter aim protection.
const MIN_TOWARD_DX_PX: f32 = 1.0;

/// 2D physical screen coordinate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenPoint {
    pub x: f32,
    pub y: f32,
}

impl ScreenPoint {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub const fn from_i32(pt: (i32, i32)) -> Self {
        Self {
            x: pt.0 as f32,
            y: pt.1 as f32,
        }
    }
}

/// Axis-aligned physical screen rectangle of the active floating hover preview card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverCardRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    /// `true` when the card sits to the left of the main list panel; `false` when to its right.
    pub opened_on_left: bool,
}

impl HoverCardRect {
    pub const fn from_i32(
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
        opened_on_left: bool,
    ) -> Self {
        Self {
            left: left as f32,
            top: top as f32,
            right: right as f32,
            bottom: bottom as f32,
            opened_on_left,
        }
    }

    /// Returns the upper and lower vertices of the card edge facing the list panel, expanded
    /// vertically by `pad_y` so aiming at top or bottom card corners stays inside the corridor.
    pub fn facing_edge_vertices(self, pad_y: f32) -> (ScreenPoint, ScreenPoint) {
        let edge_x = if self.opened_on_left {
            self.right
        } else {
            self.left
        };
        let pad = pad_y.max(0.0);
        (
            ScreenPoint::new(edge_x, self.top - pad),
            ScreenPoint::new(edge_x, self.bottom + pad),
        )
    }

    /// Returns whether `pt` lies inside or on the preview card rectangle.
    pub fn contains(self, pt: ScreenPoint) -> bool {
        pt.x >= self.left && pt.x <= self.right && pt.y >= self.top && pt.y <= self.bottom
    }
}

/// Pure 2D point-in-triangle test using consistently oriented cross products (handles both CW
/// and CCW winding orders, inclusive of triangle edges, and rejects collinear degenerate triangles).
pub fn point_in_triangle(p: ScreenPoint, a: ScreenPoint, b: ScreenPoint, c: ScreenPoint) -> bool {
    let cross = |o: ScreenPoint, u: ScreenPoint, v: ScreenPoint| -> f32 {
        (u.x - o.x) * (v.y - o.y) - (u.y - o.y) * (v.x - o.x)
    };
    let d1 = cross(p, a, b);
    let d2 = cross(p, b, c);
    let d3 = cross(p, c, a);

    if cross(a, b, c).abs() <= 1e-3 {
        return false;
    }

    let has_neg = d1 < -1e-3 || d2 < -1e-3 || d3 < -1e-3;
    let has_pos = d1 > 1e-3 || d2 > 1e-3 || d3 > 1e-3;
    !(has_neg && has_pos)
}

/// Tracks pointer trajectory against the active hover preview card to distinguish diagonal travel
/// toward the preview card from vertical row scrubbing.
#[derive(Debug, Clone, Default)]
pub struct HoverAimTracker {
    target_card: Option<HoverCardRect>,
    anchor: Option<ScreenPoint>,
    last_pos: Option<ScreenPoint>,
    last_toward_card_at: Option<Instant>,
}

impl HoverAimTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the currently visible preview card's screen rectangle and resets the aim anchor
    /// to the pointer's current screen coordinates.
    pub fn set_target_card(
        &mut self,
        card: HoverCardRect,
        cursor: Option<(i32, i32)>,
        now: Instant,
    ) {
        self.target_card = Some(card);
        let pt = cursor.map(ScreenPoint::from_i32);
        self.anchor = pt;
        self.last_pos = pt;
        self.last_toward_card_at = pt.map(|_| now);
    }

    /// Clears all tracking state when the hover preview card closes.
    pub fn clear(&mut self) {
        self.target_card = None;
        self.anchor = None;
        self.last_pos = None;
        self.last_toward_card_at = None;
    }

    /// Records the latest pointer position while the hover preview is visible so diagonal motion
    /// intent is captured before crossing into a neighboring list row.
    pub fn observe_pointer(&mut self, cursor: (i32, i32), now: Instant) {
        let Some(card) = self.target_card else {
            return;
        };
        let cur = ScreenPoint::from_i32(cursor);
        let Some(prev) = self.last_pos else {
            self.anchor = Some(cur);
            self.last_pos = Some(cur);
            self.last_toward_card_at = Some(now);
            return;
        };

        let dx = cur.x - prev.x;
        let dy = cur.y - prev.y;
        let moved_sq = dx * dx + dy * dy;
        if moved_sq < 0.25 {
            return;
        }

        let moving_toward = Self::is_moving_toward_card(card, dx, dy);
        if moving_toward {
            if self.anchor.is_none() {
                self.anchor = Some(prev);
            }
            self.last_toward_card_at = Some(now);
        } else {
            self.anchor = Some(cur);
            self.last_toward_card_at = None;
        }
        self.last_pos = Some(cur);
    }

    /// Returns `true` when switching rows should be deferred because the pointer is actively
    /// traveling inside the safe triangle corridor toward the active hover preview card.
    pub fn should_defer_row_switch(&mut self, cursor: Option<(i32, i32)>, now: Instant) -> bool {
        let Some(card) = self.target_card else {
            return false;
        };
        let Some(cur_tuple) = cursor else {
            return false;
        };
        let cur = ScreenPoint::from_i32(cur_tuple);
        if card.contains(cur) {
            return true;
        }

        let prev = match self.last_pos {
            Some(p) => p,
            None => {
                self.anchor = Some(cur);
                self.last_pos = Some(cur);
                return false;
            }
        };

        let dx = cur.x - prev.x;
        let dy = cur.y - prev.y;
        let moved_sq = dx * dx + dy * dy;

        if moved_sq >= 0.25 {
            let moving_toward = Self::is_moving_toward_card(card, dx, dy);
            self.last_pos = Some(cur);
            if moving_toward {
                self.last_toward_card_at = Some(now);
            } else {
                self.anchor = Some(cur);
                self.last_toward_card_at = None;
                return false;
            }
        }

        let within_timeout = self.last_toward_card_at.is_some_and(|at| {
            now.saturating_duration_since(at) < Duration::from_millis(CORRIDOR_DWELL_TIMEOUT_MS)
        });
        if !within_timeout {
            self.anchor = Some(cur);
            return false;
        }

        let anchor_raw = self.anchor.unwrap_or(prev);
        let anchor = ScreenPoint::new(
            if card.opened_on_left {
                anchor_raw.x + ANCHOR_BACK_PAD_PX
            } else {
                anchor_raw.x - ANCHOR_BACK_PAD_PX
            },
            anchor_raw.y,
        );
        let (v_top, v_bottom) = card.facing_edge_vertices(CORRIDOR_EDGE_PAD_PX);

        point_in_triangle(cur, anchor, v_top, v_bottom)
    }

    fn is_moving_toward_card(card: HoverCardRect, dx: f32, dy: f32) -> bool {
        let toward_dx = if card.opened_on_left { -dx } else { dx };
        toward_dx >= MIN_TOWARD_DX_PX && dy.abs() <= toward_dx * 2.4
    }
}

/// Decision emitted by the cross-gap hover popup bridge state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverBridgeAction {
    KeepOpen,
    ArmGraceTimer(Instant),
    CloseNow,
}

/// Evaluates the 140ms cross-gap bridge state machine between the slim list and the external
/// hover preview card so moving across the `8px` gap keeps the popup alive while leaving both
/// windows dismisses it cleanly.
pub fn next_hover_bridge_action(
    leave_at: Option<Instant>,
    keyboard_pinned: bool,
    over_preview: bool,
    over_main_window: bool,
    now: Instant,
) -> HoverBridgeAction {
    if over_preview || keyboard_pinned {
        return HoverBridgeAction::KeepOpen;
    }
    if let Some(left) = leave_at {
        if now.saturating_duration_since(left) >= Duration::from_millis(HOVER_BRIDGE_GRACE_MS) {
            HoverBridgeAction::CloseNow
        } else {
            HoverBridgeAction::KeepOpen
        }
    } else if !over_main_window {
        HoverBridgeAction::ArmGraceTimer(now)
    } else {
        HoverBridgeAction::KeepOpen
    }
}

/// Pure physical geometry parameters for positioning and hit-testing the hover preview popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverPopupLayoutInput {
    pub phys_canvas_w: i32,
    pub phys_canvas_h: i32,
    pub phys_card_w: i32,
    pub phys_card_h: i32,
    pub phys_card_radius: i32,
    pub phys_shadow_margin: i32,
    pub phys_row_center_y: i32,
    pub gap_phys: i32,
}

impl From<HoverPopupPlacement> for HoverPopupLayoutInput {
    fn from(p: HoverPopupPlacement) -> Self {
        Self {
            phys_canvas_w: p.phys_canvas_w,
            phys_canvas_h: p.phys_canvas_h,
            phys_card_w: p.phys_card_w,
            phys_card_h: p.phys_card_h,
            phys_card_radius: p.phys_card_radius,
            phys_shadow_margin: p.phys_shadow_margin,
            phys_row_center_y: p.phys_row_center_y,
            gap_phys: p.gap_phys,
        }
    }
}

impl From<HoverPopupLayoutInput> for HoverPopupPlacement {
    fn from(p: HoverPopupLayoutInput) -> Self {
        Self {
            phys_canvas_w: p.phys_canvas_w,
            phys_canvas_h: p.phys_canvas_h,
            phys_card_w: p.phys_card_w,
            phys_card_h: p.phys_card_h,
            phys_card_radius: p.phys_card_radius,
            phys_shadow_margin: p.phys_shadow_margin,
            phys_row_center_y: p.phys_row_center_y,
            gap_phys: p.gap_phys,
        }
    }
}

/// Predicts whether the hover preview card opens on the left side of the main panel using the
/// monitor work-area fit rule.
pub fn estimate_hover_popup_on_left(
    main_rect: (i32, i32, i32, i32),
    work_area: Option<(i32, i32, i32, i32)>,
    layout: HoverPopupLayoutInput,
) -> bool {
    let (main_l, _, main_r, _) = main_rect;
    let gap = layout.gap_phys.max(0);
    let canvas_w = layout.phys_canvas_w.max(24);
    let card_w = layout.phys_card_w.clamp(24, canvas_w);
    if let Some((wl, _, wr, _)) = work_area {
        let fits_left = i64::from(main_l) - i64::from(gap) - i64::from(card_w) >= i64::from(wl) + 4;
        let fits_right =
            i64::from(main_r) + i64::from(gap) + i64::from(card_w) <= i64::from(wr) - 4;
        fits_left || !fits_right
    } else {
        true
    }
}

/// Computes the physical screen rectangle of the hover preview card so the Safe Hover Triangle
/// aligns with the rendered card on screen.
pub fn compute_hover_card_screen_rect(
    main_rect: (i32, i32, i32, i32),
    work_area: Option<(i32, i32, i32, i32)>,
    layout: HoverPopupLayoutInput,
    on_left: bool,
) -> HoverCardRect {
    let (main_l, main_t, main_r, main_b) = main_rect;
    let gap = layout.gap_phys.max(0);
    let canvas_h = layout.phys_canvas_h.max(24);
    let card_w = layout.phys_card_w.clamp(24, layout.phys_canvas_w.max(24));
    let card_h = layout.phys_card_h.clamp(24, canvas_h);
    let pad_y = (canvas_h - card_h).max(0) / 2;

    let card_left = if on_left {
        main_l.saturating_sub(gap).saturating_sub(card_w)
    } else {
        main_r.saturating_add(gap)
    };
    let anchor_y = layout.phys_row_center_y.clamp(main_t, main_b.max(main_t));
    let canvas_y = if let Some((_, wt, _, wb)) = work_area {
        let min_vis_y = wt.saturating_add(6).saturating_sub(pad_y);
        let max_vis_y = wb
            .saturating_sub(6)
            .saturating_sub(pad_y)
            .saturating_sub(card_h)
            .max(min_vis_y);
        anchor_y
            .saturating_sub(canvas_h / 2)
            .clamp(min_vis_y, max_vis_y)
    } else {
        anchor_y.saturating_sub(canvas_h / 2)
    };
    let card_top = canvas_y.saturating_add(pad_y);
    HoverCardRect::from_i32(
        card_left,
        card_top,
        card_left.saturating_add(card_w),
        card_top.saturating_add(card_h),
        on_left,
    )
}

/// Bounded exponential-backoff state machine (`[1, 2, 5, 10, 10, 10]` seconds) for self-healing
/// system tray icon registration.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayRetryState {
    attempts: usize,
    next_attempt_at: Option<Instant>,
}

impl TrayRetryState {
    pub const fn new() -> Self {
        Self {
            attempts: 0,
            next_attempt_at: None,
        }
    }

    pub fn reset(&mut self) {
        self.attempts = 0;
        self.next_attempt_at = None;
    }

    pub const fn attempts(&self) -> usize {
        self.attempts
    }

    /// Returns `true` when another retry attempt is permitted and its backoff window has elapsed.
    pub fn should_retry(&mut self, now: Instant) -> bool {
        if self.attempts >= TRAY_RETRY_BACKOFF_SECS.len() {
            return false;
        }
        match self.next_attempt_at {
            None => {
                let delay = Duration::from_secs(TRAY_RETRY_BACKOFF_SECS[0]);
                self.next_attempt_at = Some(now + delay);
                false
            }
            Some(due) => now >= due,
        }
    }

    /// Records the outcome of a retry attempt and advances the backoff schedule on failure.
    pub fn record_attempt(&mut self, now: Instant, succeeded: bool) {
        if succeeded {
            self.reset();
            return;
        }
        self.attempts = self.attempts.saturating_add(1);
        if let Some(&delay_secs) = TRAY_RETRY_BACKOFF_SECS.get(self.attempts) {
            self.next_attempt_at = Some(now + Duration::from_secs(delay_secs));
        } else {
            self.next_attempt_at = None;
        }
    }
}

/// Decision emitted by the fullscreen docked-capsule visibility coordinator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FullscreenCapsuleAction {
    None,
    HideCapsule,
    RestoreCapsule,
}

/// Evaluates whether the docked mini-capsule should hide for an active fullscreen application
/// or restore once fullscreen exits (or when fullscreen auto-hide is disabled).
pub const fn evaluate_fullscreen_capsule_action(
    hide_enabled: bool,
    blur_behavior: WindowBlurBehavior,
    is_capsule_idle: bool,
    hidden_for_fullscreen: bool,
    fullscreen_active: bool,
) -> FullscreenCapsuleAction {
    if !hide_enabled || !matches!(blur_behavior, WindowBlurBehavior::DockRightCapsule) {
        return if hidden_for_fullscreen
            && matches!(blur_behavior, WindowBlurBehavior::DockRightCapsule)
        {
            FullscreenCapsuleAction::RestoreCapsule
        } else {
            FullscreenCapsuleAction::None
        };
    }

    if fullscreen_active {
        if is_capsule_idle && !hidden_for_fullscreen {
            FullscreenCapsuleAction::HideCapsule
        } else {
            FullscreenCapsuleAction::None
        }
    } else if hidden_for_fullscreen {
        FullscreenCapsuleAction::RestoreCapsule
    } else {
        FullscreenCapsuleAction::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_in_triangle_handles_inside_outside_and_degenerate_cases() {
        let a = ScreenPoint::new(100.0, 50.0);
        let b = ScreenPoint::new(0.0, 0.0);
        let c = ScreenPoint::new(0.0, 100.0);

        assert!(point_in_triangle(ScreenPoint::new(40.0, 50.0), a, b, c));
        assert!(point_in_triangle(ScreenPoint::new(20.0, 35.0), a, b, c));
        assert!(!point_in_triangle(ScreenPoint::new(80.0, 5.0), a, b, c));
        assert!(!point_in_triangle(ScreenPoint::new(120.0, 50.0), a, b, c));

        assert!(point_in_triangle(ScreenPoint::new(40.0, 50.0), a, c, b));
        assert!(!point_in_triangle(ScreenPoint::new(80.0, 5.0), a, c, b));

        assert!(!point_in_triangle(
            ScreenPoint::new(50.0, 50.0),
            ScreenPoint::new(0.0, 50.0),
            ScreenPoint::new(100.0, 50.0),
            ScreenPoint::new(200.0, 50.0),
        ));
    }

    #[test]
    fn diagonal_move_toward_left_and_right_cards_defers_neighbor_row_switch() {
        let mut tracker = HoverAimTracker::new();
        let t0 = Instant::now();
        let left_card = HoverCardRect::from_i32(172, 200, 492, 460, true);
        tracker.set_target_card(left_card, Some((620, 260)), t0);
        assert!(tracker.should_defer_row_switch(Some((580, 295)), t0 + Duration::from_millis(20)));
        assert!(tracker.should_defer_row_switch(Some((530, 330)), t0 + Duration::from_millis(40)));

        let right_card = HoverCardRect::from_i32(340, 180, 660, 440, false);
        tracker.set_target_card(right_card, Some((180, 250)), t0);
        assert!(tracker.should_defer_row_switch(Some((230, 285)), t0 + Duration::from_millis(20)));
        assert!(tracker.should_defer_row_switch(Some((295, 320)), t0 + Duration::from_millis(45)));
    }

    #[test]
    fn vertical_scrub_away_motion_and_dwell_timeout_release_corridor() {
        let mut tracker = HoverAimTracker::new();
        let t0 = Instant::now();
        let card = HoverCardRect::from_i32(172, 200, 492, 460, true);
        tracker.set_target_card(card, Some((620, 260)), t0);

        assert!(!tracker.should_defer_row_switch(Some((620, 305)), t0 + Duration::from_millis(16)));

        tracker.set_target_card(card, Some((600, 260)), t0);
        assert!(!tracker.should_defer_row_switch(Some((630, 270)), t0 + Duration::from_millis(16)));

        tracker.set_target_card(card, Some((620, 260)), t0);
        assert!(tracker.should_defer_row_switch(Some((580, 295)), t0 + Duration::from_millis(20)));
        assert!(
            !tracker.should_defer_row_switch(Some((580, 295)), t0 + Duration::from_millis(220))
        );
    }

    #[test]
    fn hover_bridge_and_layout_estimation_behave_deterministically() {
        let t0 = Instant::now();
        assert_eq!(
            next_hover_bridge_action(
                Some(t0),
                false,
                false,
                false,
                t0 + Duration::from_millis(80)
            ),
            HoverBridgeAction::KeepOpen
        );
        assert_eq!(
            next_hover_bridge_action(
                Some(t0),
                false,
                false,
                false,
                t0 + Duration::from_millis(HOVER_BRIDGE_GRACE_MS + 5)
            ),
            HoverBridgeAction::CloseNow
        );
        let t_leave = t0 + Duration::from_secs(2);
        assert_eq!(
            next_hover_bridge_action(None, false, false, false, t_leave),
            HoverBridgeAction::ArmGraceTimer(t_leave)
        );

        let layout = HoverPopupLayoutInput {
            phys_canvas_w: 340,
            phys_canvas_h: 560,
            phys_card_w: 280,
            phys_card_h: 200,
            phys_card_radius: 12,
            phys_shadow_margin: 52,
            phys_row_center_y: 300,
            gap_phys: 8,
        };
        assert!(estimate_hover_popup_on_left(
            (1580, 100, 1908, 520),
            Some((0, 0, 1920, 1040)),
            layout,
        ));
        assert!(!estimate_hover_popup_on_left(
            (12, 100, 340, 520),
            Some((0, 0, 1920, 1040)),
            layout,
        ));
        let rect = compute_hover_card_screen_rect(
            (1580, 100, 1908, 520),
            Some((0, 0, 1920, 1040)),
            layout,
            true,
        );
        assert_eq!(rect.right, 1572.0);
        assert_eq!(rect.left, 1292.0);
        assert!(rect.opened_on_left);
    }

    #[test]
    fn tray_retry_and_fullscreen_capsule_policies_cover_all_transitions() {
        let mut retry = TrayRetryState::new();
        let mut now = Instant::now();
        assert!(!retry.should_retry(now));
        for &delay_secs in TRAY_RETRY_BACKOFF_SECS {
            assert!(!retry.should_retry(now + Duration::from_millis(delay_secs * 1000 - 1)));
            now += Duration::from_secs(delay_secs);
            assert!(retry.should_retry(now));
            retry.record_attempt(now, false);
        }
        assert!(!retry.should_retry(now + Duration::from_secs(3600)));
        retry.reset();
        assert_eq!(retry.attempts(), 0);

        assert_eq!(
            evaluate_fullscreen_capsule_action(
                true,
                WindowBlurBehavior::DockRightCapsule,
                true,
                false,
                true,
            ),
            FullscreenCapsuleAction::HideCapsule
        );
        assert_eq!(
            evaluate_fullscreen_capsule_action(
                true,
                WindowBlurBehavior::DockRightCapsule,
                false,
                true,
                false,
            ),
            FullscreenCapsuleAction::RestoreCapsule
        );
        assert_eq!(
            evaluate_fullscreen_capsule_action(
                false,
                WindowBlurBehavior::DockRightCapsule,
                false,
                true,
                true,
            ),
            FullscreenCapsuleAction::RestoreCapsule
        );
        assert_eq!(
            evaluate_fullscreen_capsule_action(
                true,
                WindowBlurBehavior::AutoHide,
                false,
                true,
                false,
            ),
            FullscreenCapsuleAction::None
        );
    }
}
