//! Zero-dependency 120Hz Apple Liquid Glass sliding pill spring state and GPUI renderer.
//!
//! Drives recessed segmented tracks (filter bar, language switcher, UI scale & opacity
//! segmented pills) using [`SpringConfig::liquid_pill`] (`k = 380, d = 28`) with volume-preserving
//! elastic stretch anchored at the thumb center:
//!
//! - `stretch_x = 1.0 + (vel.abs() / 1800.0).min(0.18)`
//! - `stretch_y = 1.0 / stretch_x.sqrt()`
//!
//! Automatically halts frame ticks at rest (`0` idle CPU) and degrades instantaneously to `0ms`
//! snaps when `smooth_animation` is `false` (Reduce Motion).

use std::time::Instant;

use gpui_kit::{AnyElement, IntoElement, Styled, div, px};

use crate::shell::spring::{SpringConfig, SpringState};
use crate::theme::glass::GlassTokens;

/// Horizontal geometry of a single slot inside a recessed segmented pill track (logical pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PillSlotLayout {
    pub x: f32,
    pub width: f32,
}

impl PillSlotLayout {
    pub const fn new(x: f32, width: f32) -> Self {
        Self { x, width }
    }

    pub const fn center_x(self) -> f32 {
        self.x + self.width * 0.5
    }
}

/// Computed per-frame bounding box and stretch factors for the underlying sliding thumb.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidThumbFrame {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub stretch_x: f32,
    pub stretch_y: f32,
}

/// Reusable physical spring driver for Apple Liquid Glass sliding segmented pills.
#[derive(Debug, Clone)]
pub struct LiquidPillSpring {
    active_index: usize,
    center_x: SpringState,
    width: SpringState,
    initialized: bool,
    running: bool,
    last_tick: Option<Instant>,
}

impl LiquidPillSpring {
    /// Maximum horizontal velocity-induced stretch ratio (`+18%`, matching Figma `scaleX = 1.18`).
    pub const MAX_STRETCH_DELTA: f32 = 0.18;
    /// Velocity denominator (`px/s`) mapping slide speed into elastic stretch.
    pub const STRETCH_VELOCITY_DIVISOR: f32 = 1800.0;

    /// Creates an uninitialized pill spring positioned logically at `initial_index`.
    /// The first `set_target_*` call snaps silently into place without a startup jump.
    pub fn new(initial_index: usize) -> Self {
        let cfg = SpringConfig::liquid_pill();
        Self {
            active_index: initial_index,
            center_x: SpringState::new(0.0, 0.0, cfg),
            width: SpringState::new(0.0, 0.0, cfg),
            initialized: false,
            running: false,
            last_tick: None,
        }
    }

    /// Computes slot geometry for a track of uniform-width segments.
    pub fn uniform_slot(
        index: usize,
        slot_width: f32,
        slot_gap: f32,
        pad_x: f32,
    ) -> PillSlotLayout {
        let w = slot_width.max(1.0);
        let gap = slot_gap.max(0.0);
        let x = pad_x + (index as f32) * (w + gap);
        PillSlotLayout { x, width: w }
    }

    /// Computes slot geometry for a track with dynamic per-segment widths.
    pub fn slot_from_widths(
        widths: &[f32],
        index: usize,
        slot_gap: f32,
        pad_x: f32,
    ) -> PillSlotLayout {
        if widths.is_empty() {
            return PillSlotLayout::new(pad_x, 0.0);
        }
        let clamped = index.min(widths.len() - 1);
        let gap = slot_gap.max(0.0);
        let mut x = pad_x;
        for &w in &widths[..clamped] {
            x += w.max(1.0) + gap;
        }
        PillSlotLayout {
            x,
            width: widths[clamped].max(1.0),
        }
    }

    /// Snaps immediately (`0ms`) to `slot` and stops any active animation.
    pub fn snap_to_slot(&mut self, index: usize, slot: PillSlotLayout) {
        let cfg = SpringConfig::liquid_pill();
        let cx = slot.center_x();
        let w = slot.width.max(1.0);
        self.active_index = index;
        self.center_x = SpringState::new(cx, cx, cfg);
        self.width = SpringState::new(w, w, cfg);
        self.initialized = true;
        self.running = false;
        self.last_tick = None;
    }

    /// Updates the active segment target. Returns `true` when the caller should schedule
    /// window animation frames (`tick_now`) until settled.
    pub fn set_target_slot(
        &mut self,
        index: usize,
        slot: PillSlotLayout,
        smooth_animation: bool,
    ) -> bool {
        let target_cx = slot.center_x();
        let target_w = slot.width.max(1.0);

        if !self.initialized || !smooth_animation {
            self.snap_to_slot(index, slot);
            return false;
        }

        // If layout geometry changed (e.g. UI scale resize) while staying on the same segment
        // and not actively sliding, snap silently to avoid spurious bounce.
        if self.active_index == index && !self.running {
            if (self.center_x.target - target_cx).abs() > 0.01
                || (self.width.target - target_w).abs() > 0.01
            {
                self.snap_to_slot(index, slot);
            }
            return false;
        }

        let changed = self.active_index != index
            || (self.center_x.target - target_cx).abs() > 0.01
            || (self.width.target - target_w).abs() > 0.01;
        if !changed {
            return self.running;
        }

        self.active_index = index;
        self.center_x.retarget(target_cx);
        self.width.retarget(target_w);

        if self.center_x.is_settled() && self.width.is_settled() {
            self.snap_to_slot(index, slot);
            return false;
        }

        if !self.running {
            self.running = true;
            self.last_tick = Some(Instant::now());
        }
        true
    }

    /// Convenience helper targeting a uniform-width segment track.
    pub fn set_target_uniform(
        &mut self,
        index: usize,
        slot_width: f32,
        slot_gap: f32,
        pad_x: f32,
        smooth_animation: bool,
    ) -> bool {
        let slot = Self::uniform_slot(index, slot_width, slot_gap, pad_x);
        self.set_target_slot(index, slot, smooth_animation)
    }

    /// Convenience helper targeting a variable-width segment track.
    pub fn set_target_widths(
        &mut self,
        index: usize,
        widths: &[f32],
        slot_gap: f32,
        pad_x: f32,
        smooth_animation: bool,
    ) -> bool {
        let slot = Self::slot_from_widths(widths, index, slot_gap, pad_x);
        self.set_target_slot(index, slot, smooth_animation)
    }

    /// Advances the spring deterministically by `dt_secs`. Returns `true` if still animating.
    pub fn step_dt(&mut self, dt_secs: f32) -> bool {
        if !self.running {
            return false;
        }
        self.center_x.step(dt_secs);
        self.width.step(dt_secs);
        if self.center_x.is_settled() && self.width.is_settled() {
            self.center_x.position = self.center_x.target;
            self.center_x.velocity = 0.0;
            self.width.position = self.width.target;
            self.width.velocity = 0.0;
            self.running = false;
            self.last_tick = None;
            return false;
        }
        true
    }

    /// Advances the spring using wall-clock elapsed time since the previous frame.
    /// Returns `true` while motion continues and `false` once settled (`0` idle CPU).
    pub fn tick_now(&mut self) -> bool {
        if !self.running {
            return false;
        }
        let now = Instant::now();
        let dt = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(1.0 / 240.0, 0.05);
        self.last_tick = Some(now);
        self.step_dt(dt)
    }

    /// Returns `true` while the thumb spring is actively sliding or settling.
    pub const fn is_animating(&self) -> bool {
        self.running
    }

    /// Returns the currently targeted segment index.
    #[cfg(test)]
    pub const fn active_index(&self) -> usize {
        self.active_index
    }

    /// Current horizontal thumb center velocity in logical `px/s`.
    #[cfg(test)]
    pub const fn velocity(&self) -> f32 {
        self.center_x.velocity
    }

    /// Computes `(stretch_x, stretch_y)` strictly from current velocity:
    /// `stretch_x = 1.0 + (vel.abs() / 1800.0).min(0.18)` and `stretch_y = 1.0 / stretch_x.sqrt()`.
    pub fn stretch_factors(&self) -> (f32, f32) {
        let stretch_x = 1.0
            + (self.center_x.velocity.abs() / Self::STRETCH_VELOCITY_DIVISOR)
                .min(Self::MAX_STRETCH_DELTA);
        let stretch_y = 1.0 / stretch_x.sqrt();
        (stretch_x, stretch_y)
    }

    /// Computes center-anchored absolute coordinates and deformed size for the sliding thumb.
    pub fn thumb_frame(&self, base_height: f32, pad_y: f32) -> LiquidThumbFrame {
        let (stretch_x, stretch_y) = self.stretch_factors();
        let base_w = self.width.position.max(0.0);
        let base_h = base_height.max(1.0);
        let width = base_w * stretch_x;
        let height = base_h * stretch_y;
        let left = self.center_x.position - width * 0.5;
        let top = pad_y + (base_h - height) * 0.5;
        LiquidThumbFrame {
            left,
            top,
            width,
            height,
            stretch_x,
            stretch_y,
        }
    }

    /// Returns the normalized `[0.0, 1.0]` overlap of the sliding thumb with `slot`, enabling
    /// smooth label ink cross-fades as the liquid pill glides across segments.
    pub fn text_color_blend(&self, slot: PillSlotLayout) -> f32 {
        if !self.initialized || slot.width <= 0.0 {
            return 0.0;
        }
        let half_w = (self.width.position * 0.5).max(1.0);
        let thumb_l = self.center_x.position - half_w;
        let thumb_r = self.center_x.position + half_w;
        let slot_l = slot.x;
        let slot_r = slot.x + slot.width;
        let overlap = (thumb_r.min(slot_r) - thumb_l.max(slot_l)).max(0.0);
        (overlap / slot.width).clamp(0.0, 1.0)
    }

    /// Renders the underlying absolute-positioned Apple Liquid Glass sliding thumb.
    /// Place this as the first child of a `div().relative()` recessed track container.
    pub fn render_thumb(&self, base_height: f32, pad_y: f32, glass: &GlassTokens) -> AnyElement {
        let frame = self.thumb_frame(base_height, pad_y);
        div()
            .absolute()
            .left(px(frame.left))
            .top(px(frame.top))
            .w(px(frame.width))
            .h(px(frame.height))
            .rounded_full()
            .bg(glass.pill_thumb_bg)
            .border_1()
            .border_color(glass.pill_thumb_border)
            .shadow(glass.pill_thumb_shadow())
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn liquid_pill_converges_cleanly_and_stops_animating_at_rest() {
        let mut pill = LiquidPillSpring::new(0);
        // Initial sync snaps cleanly without scheduling animation.
        assert!(!pill.set_target_uniform(0, 48.0, 0.0, 3.0, true));
        assert!(!pill.is_animating());

        // Jump from tab 0 to tab 4 (192px travel).
        assert!(pill.set_target_uniform(4, 48.0, 0.0, 3.0, true));
        assert!(pill.is_animating());

        let mut max_stretch_x = 1.0_f32;
        let mut min_stretch_y = 1.0_f32;
        let mut steps = 0usize;
        while pill.step_dt(1.0 / 120.0) && steps < 200 {
            let frame = pill.thumb_frame(22.0, 3.0);
            assert!(
                frame.stretch_x >= 1.0 && frame.stretch_x <= 1.18 + 1e-5,
                "stretch_x out of bounds: {}",
                frame.stretch_x
            );
            let expected_y = 1.0 / frame.stretch_x.sqrt();
            assert!(
                (frame.stretch_y - expected_y).abs() < 1e-5,
                "stretch_y mismatch: {} vs {}",
                frame.stretch_y,
                expected_y
            );
            // Center anchor invariant: left + width/2 == current center_x.
            let rendered_center = frame.left + frame.width * 0.5;
            assert!((rendered_center - pill.center_x.position).abs() < 1e-4);

            max_stretch_x = max_stretch_x.max(frame.stretch_x);
            min_stretch_y = min_stretch_y.min(frame.stretch_y);
            steps += 1;
        }

        assert!(
            max_stretch_x > 1.10 && max_stretch_x <= 1.18 + 1e-5,
            "expected visible elastic stretch, got {max_stretch_x}"
        );
        assert!(min_stretch_y < 0.96);
        assert!(
            !pill.is_animating(),
            "spring must stop at rest (0 idle CPU)"
        );

        let settled = pill.thumb_frame(22.0, 3.0);
        assert_eq!(settled.stretch_x, 1.0);
        assert_eq!(settled.stretch_y, 1.0);
        assert!((settled.left - (3.0 + 4.0 * 48.0)).abs() < 1e-4);
        assert!((settled.top - 3.0).abs() < 1e-4);
        assert!((settled.width - 48.0).abs() < 1e-4);
        assert!((settled.height - 22.0).abs() < 1e-4);
    }

    #[test]
    fn reduce_motion_snaps_immediately_with_zero_frames() {
        let mut pill = LiquidPillSpring::new(0);
        pill.set_target_uniform(0, 50.0, 2.0, 3.0, false);
        assert!(!pill.set_target_uniform(3, 50.0, 2.0, 3.0, false));
        assert!(!pill.is_animating());
        assert_eq!(pill.active_index(), 3);

        let frame = pill.thumb_frame(22.0, 3.0);
        assert_eq!(frame.stretch_x, 1.0);
        assert_eq!(frame.stretch_y, 1.0);
        assert!((frame.left - (3.0 + 3.0 * 52.0)).abs() < 1e-4);
    }

    #[test]
    fn dynamic_slot_widths_and_midflight_retarget_converge_without_jump() {
        let widths = [44.0, 72.0, 56.0, 90.0];
        let mut pill = LiquidPillSpring::new(0);
        pill.set_target_widths(0, &widths, 2.0, 3.0, true);
        assert!(pill.set_target_widths(3, &widths, 2.0, 3.0, true));

        for _ in 0..8 {
            pill.step_dt(1.0 / 120.0);
        }
        let pos_mid = pill.center_x.position;
        let vel_mid = pill.velocity();
        assert!(vel_mid > 100.0);

        // Reverse mid-flight back to slot 1 (width 72).
        assert!(pill.set_target_widths(1, &widths, 2.0, 3.0, true));
        assert_eq!(pill.center_x.position, pos_mid);
        assert_eq!(pill.velocity(), vel_mid);

        for _ in 0..160 {
            if !pill.step_dt(1.0 / 120.0) {
                break;
            }
        }
        assert!(!pill.is_animating());
        let expected_slot1 = LiquidPillSpring::slot_from_widths(&widths, 1, 2.0, 3.0);
        let settled = pill.thumb_frame(22.0, 3.0);
        assert!((settled.left - expected_slot1.x).abs() < 1e-3);
        assert!((settled.width - expected_slot1.width).abs() < 1e-3);
        assert!((pill.text_color_blend(expected_slot1) - 1.0).abs() < 1e-3);
    }
}
