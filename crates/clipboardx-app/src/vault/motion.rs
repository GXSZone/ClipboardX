//! Second-order spring micro-interaction engine for the Account Vault surfaces.
//!
//! Drives VSync-aligned 120Hz animations without breaking any cross-module public signatures:
//! - Left list active `3px` mercury bar vertical pulse (`22 -> 28 -> 22`) on row switch
//! - Detail autofill 4-step capsule staggered wave highlight & `Enter ↵` bounce on entry/toggle change
//! - Smooth spring-driven `32×18` Apple Liquid Glass toggle knob slide (detail & editor)
//! - Editor 4-segment password strength staggered fill-in wave on strength tier transitions
//!
//! Strictly 0 CPU at rest: only schedules `window.request_animation_frame()` while at least one
//! active [`SpringState`] has not yet settled.

use std::cell::RefCell;
use std::time::Instant;

use clipboardx_model::VaultEntryId;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, canvas, px};

use crate::shell::spring::{SpringConfig, SpringState};

const MERCURY_BAR_REST_HEIGHT: f32 = 22.0;
const MERCURY_BAR_IMPULSE_VELOCITY: f32 = 170.0;
const STRENGTH_STAGGER_SECS: f32 = 0.036;

/// Snapshot of active row mercury bar animation for the current frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RowBarMotionFrame {
    pub height_px: f32,
    pub is_animating: bool,
}

/// Snapshot of detail card sequence wave and auto-submit toggle animations.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DetailMotionFrame {
    /// Highlight pulse intensity (`0.0..=1.0`) for each of the 4 sequence steps.
    pub step_pulses: [f32; 4],
    /// Smoothly interpolated toggle position (`0.0` = off, `1.0` = on).
    pub toggle_progress: f32,
    pub is_animating: bool,
}

/// Snapshot of editor strength-bar staggered fill and auto-submit toggle animations.
#[derive(Debug, Clone, Copy)]
pub(crate) struct EditorMotionFrame {
    /// Fill progress (`0.0..=1.0`) for each of the 4 strength bar segments.
    pub segment_fills: [f32; 4],
    /// Smoothly interpolated toggle position (`0.0` = off, `1.0` = on).
    pub toggle_progress: f32,
    pub is_animating: bool,
}

/// Stateful spring coordinator for vault micro-interactions.
pub(crate) struct VaultMotionState {
    smooth_enabled: bool,

    // Active row mercury bar vertical pulse (`22 -> 28 -> 22`)
    last_row_entry: Option<VaultEntryId>,
    row_bar_spring: SpringState,
    row_last_tick: Option<Instant>,

    // Detail card sequence highlight wave & toggle knob spring
    last_detail_entry: Option<VaultEntryId>,
    last_detail_auto_submit: Option<bool>,
    seq_wave_spring: SpringState,
    enter_pulse_spring: SpringState,
    detail_toggle_spring: SpringState,
    detail_last_tick: Option<Instant>,

    // Editor 4-segment strength bar staggered springs & toggle knob spring
    last_strength_level: Option<u8>,
    strength_springs: [SpringState; 4],
    strength_delays: [f32; 4],
    last_editor_auto_submit: Option<bool>,
    editor_toggle_spring: SpringState,
    editor_last_tick: Option<Instant>,
}

impl Default for VaultMotionState {
    fn default() -> Self {
        Self::new(true)
    }
}

impl VaultMotionState {
    pub(crate) fn new(smooth_enabled: bool) -> Self {
        let rest_bar = SpringState::new(
            MERCURY_BAR_REST_HEIGHT,
            MERCURY_BAR_REST_HEIGHT,
            SpringConfig::popover_bounce(),
        );
        let rest_wave = SpringState::new(4.6, 4.6, SpringConfig::fluid_gentle());
        let rest_enter = SpringState::new(0.0, 0.0, SpringConfig::popover_bounce());
        let rest_toggle = SpringState::new(1.0, 1.0, SpringConfig::popover_bounce());
        let rest_seg = SpringState::new(0.0, 0.0, SpringConfig::snappy_reveal());

        Self {
            smooth_enabled,
            last_row_entry: None,
            row_bar_spring: rest_bar,
            row_last_tick: None,
            last_detail_entry: None,
            last_detail_auto_submit: None,
            seq_wave_spring: rest_wave,
            enter_pulse_spring: rest_enter,
            detail_toggle_spring: rest_toggle,
            detail_last_tick: None,
            last_strength_level: None,
            strength_springs: [rest_seg; 4],
            strength_delays: [0.0; 4],
            last_editor_auto_submit: None,
            editor_toggle_spring: rest_toggle,
            editor_last_tick: None,
        }
    }

    /// Samples the active row mercury bar height and advances its spring by `dt_secs`.
    pub(crate) fn sample_row_bar_dt(
        &mut self,
        entry_id: VaultEntryId,
        dt_secs: f32,
    ) -> RowBarMotionFrame {
        match self.last_row_entry {
            None => {
                self.last_row_entry = Some(entry_id);
                self.row_bar_spring = SpringState::new(
                    MERCURY_BAR_REST_HEIGHT,
                    MERCURY_BAR_REST_HEIGHT,
                    SpringConfig::popover_bounce(),
                );
            }
            Some(prev) if prev != entry_id => {
                self.last_row_entry = Some(entry_id);
                if self.smooth_enabled {
                    // Launch an upward velocity impulse so height pulses 22 -> ~28 -> 22 cleanly.
                    self.row_bar_spring = SpringState::with_velocity(
                        MERCURY_BAR_REST_HEIGHT,
                        MERCURY_BAR_REST_HEIGHT,
                        MERCURY_BAR_IMPULSE_VELOCITY,
                        SpringConfig::popover_bounce(),
                    );
                } else {
                    self.row_bar_spring = SpringState::new(
                        MERCURY_BAR_REST_HEIGHT,
                        MERCURY_BAR_REST_HEIGHT,
                        SpringConfig::popover_bounce(),
                    );
                }
            }
            Some(_) => {}
        }

        if dt_secs > 0.0 && !self.row_bar_spring.is_settled() {
            self.row_bar_spring.step(dt_secs);
        }

        let height_px = self.row_bar_spring.position.clamp(19.0, 29.0);
        let is_animating = !self.row_bar_spring.is_settled();
        RowBarMotionFrame {
            height_px,
            is_animating,
        }
    }

    /// Samples the detail card 4-step sequence wave and auto-submit toggle spring.
    pub(crate) fn sample_detail_dt(
        &mut self,
        entry_id: VaultEntryId,
        auto_submit: bool,
        dt_secs: f32,
    ) -> DetailMotionFrame {
        let target_toggle = if auto_submit { 1.0 } else { 0.0 };
        let entry_changed = self.last_detail_entry.is_some_and(|prev| prev != entry_id);
        let toggle_changed = self
            .last_detail_auto_submit
            .is_some_and(|prev| prev != auto_submit);

        if self.last_detail_entry.is_none() {
            self.last_detail_entry = Some(entry_id);
            self.last_detail_auto_submit = Some(auto_submit);
            self.detail_toggle_spring =
                SpringState::new(target_toggle, target_toggle, SpringConfig::popover_bounce());
            self.seq_wave_spring = SpringState::new(4.6, 4.6, SpringConfig::fluid_gentle());
            self.enter_pulse_spring = SpringState::new(0.0, 0.0, SpringConfig::popover_bounce());
        } else {
            if entry_changed {
                self.last_detail_entry = Some(entry_id);
                self.last_detail_auto_submit = Some(auto_submit);
                if self.smooth_enabled {
                    self.seq_wave_spring =
                        SpringState::new(-0.35, 4.6, SpringConfig::fluid_gentle());
                    self.detail_toggle_spring.retarget(target_toggle);
                } else {
                    self.seq_wave_spring = SpringState::new(4.6, 4.6, SpringConfig::fluid_gentle());
                    self.detail_toggle_spring = SpringState::new(
                        target_toggle,
                        target_toggle,
                        SpringConfig::popover_bounce(),
                    );
                }
            } else if toggle_changed {
                self.last_detail_auto_submit = Some(auto_submit);
                if self.smooth_enabled {
                    self.detail_toggle_spring.retarget(target_toggle);
                    self.seq_wave_spring =
                        SpringState::new(-0.2, 4.6, SpringConfig::fluid_gentle());
                    if auto_submit {
                        self.enter_pulse_spring = SpringState::with_velocity(
                            0.0,
                            0.0,
                            11.0,
                            SpringConfig::popover_bounce(),
                        );
                    }
                } else {
                    self.detail_toggle_spring = SpringState::new(
                        target_toggle,
                        target_toggle,
                        SpringConfig::popover_bounce(),
                    );
                }
            }
        }

        if dt_secs > 0.0 {
            if !self.seq_wave_spring.is_settled() {
                self.seq_wave_spring.step(dt_secs);
            }
            if !self.enter_pulse_spring.is_settled() {
                self.enter_pulse_spring.step(dt_secs);
            }
            if !self.detail_toggle_spring.is_settled() {
                self.detail_toggle_spring.step(dt_secs);
            }
        }

        let wave_active = !self.seq_wave_spring.is_settled();
        let wave_pos = self.seq_wave_spring.position;
        let enter_bonus = if !self.enter_pulse_spring.is_settled() {
            self.enter_pulse_spring.position.abs().clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut step_pulses = [0.0_f32; 4];
        if wave_active {
            for (idx, pulse) in step_pulses.iter_mut().enumerate() {
                let center = idx as f32 + 0.45;
                let dist = (wave_pos - center).abs();
                *pulse = (1.0 - dist / 0.95).clamp(0.0, 1.0);
            }
        }
        if enter_bonus > 0.0 {
            step_pulses[3] = step_pulses[3].max(enter_bonus);
        }

        let is_animating = !self.seq_wave_spring.is_settled()
            || !self.enter_pulse_spring.is_settled()
            || !self.detail_toggle_spring.is_settled();

        DetailMotionFrame {
            step_pulses,
            toggle_progress: self.detail_toggle_spring.position.clamp(0.0, 1.0),
            is_animating,
        }
    }

    /// Samples the editor 4-segment strength bar staggered springs and auto-submit toggle spring.
    pub(crate) fn sample_editor_dt(
        &mut self,
        strength_level: u8,
        auto_submit: bool,
        dt_secs: f32,
    ) -> EditorMotionFrame {
        let clamped_level = strength_level.min(4);
        let target_toggle = if auto_submit { 1.0 } else { 0.0 };

        match self.last_strength_level {
            None => {
                self.last_strength_level = Some(clamped_level);
                for idx in 0..4 {
                    let target = if (idx as u8) < clamped_level {
                        1.0
                    } else {
                        0.0
                    };
                    self.strength_springs[idx] =
                        SpringState::new(target, target, SpringConfig::snappy_reveal());
                    self.strength_delays[idx] = 0.0;
                }
            }
            Some(prev) if prev != clamped_level => {
                self.last_strength_level = Some(clamped_level);
                let rising = clamped_level > prev;
                for idx in 0..4 {
                    let target = if (idx as u8) < clamped_level {
                        1.0
                    } else {
                        0.0
                    };
                    if self.smooth_enabled {
                        self.strength_springs[idx].retarget(target);
                        if rising && (idx as u8) >= prev && (idx as u8) < clamped_level {
                            let step_offset = (idx as u8 - prev) as f32;
                            self.strength_delays[idx] = step_offset * STRENGTH_STAGGER_SECS;
                        } else {
                            self.strength_delays[idx] = 0.0;
                        }
                    } else {
                        self.strength_springs[idx] =
                            SpringState::new(target, target, SpringConfig::snappy_reveal());
                        self.strength_delays[idx] = 0.0;
                    }
                }
            }
            Some(_) => {}
        }

        match self.last_editor_auto_submit {
            None => {
                self.last_editor_auto_submit = Some(auto_submit);
                self.editor_toggle_spring =
                    SpringState::new(target_toggle, target_toggle, SpringConfig::popover_bounce());
            }
            Some(prev) if prev != auto_submit => {
                self.last_editor_auto_submit = Some(auto_submit);
                if self.smooth_enabled {
                    self.editor_toggle_spring.retarget(target_toggle);
                } else {
                    self.editor_toggle_spring = SpringState::new(
                        target_toggle,
                        target_toggle,
                        SpringConfig::popover_bounce(),
                    );
                }
            }
            Some(_) => {}
        }

        if dt_secs > 0.0 {
            for idx in 0..4 {
                if self.strength_delays[idx] > 0.0 {
                    let rem = self.strength_delays[idx] - dt_secs;
                    if rem > 0.0 {
                        self.strength_delays[idx] = rem;
                        continue;
                    }
                    let leftover = -rem;
                    self.strength_delays[idx] = 0.0;
                    if leftover > 0.0 && !self.strength_springs[idx].is_settled() {
                        self.strength_springs[idx].step(leftover);
                    }
                } else if !self.strength_springs[idx].is_settled() {
                    self.strength_springs[idx].step(dt_secs);
                }
            }
            if !self.editor_toggle_spring.is_settled() {
                self.editor_toggle_spring.step(dt_secs);
            }
        }

        let mut segment_fills = [0.0_f32; 4];
        let mut segments_animating = false;
        for (idx, fill) in segment_fills.iter_mut().enumerate() {
            *fill = self.strength_springs[idx].position.clamp(0.0, 1.0);
            if self.strength_delays[idx] > 0.0 || !self.strength_springs[idx].is_settled() {
                segments_animating = true;
            }
        }
        let is_animating = segments_animating || !self.editor_toggle_spring.is_settled();

        EditorMotionFrame {
            segment_fills,
            toggle_progress: self.editor_toggle_spring.position.clamp(0.0, 1.0),
            is_animating,
        }
    }

    fn elapsed_dt(slot: &mut Option<Instant>, is_active: bool) -> f32 {
        let now = Instant::now();
        let dt = match *slot {
            Some(prev) => {
                let raw = now.saturating_duration_since(prev).as_secs_f32();
                if raw < 0.0005 { 0.0 } else { raw.min(0.05) }
            }
            None => 0.0,
        };
        if is_active || dt > 0.0 {
            *slot = Some(now);
        }
        dt
    }
}

thread_local! {
    static VAULT_MOTION: RefCell<VaultMotionState> = RefCell::new(VaultMotionState::default());
}

/// Samples the active vault row mercury bar motion frame using real wall-clock delta.
pub(crate) fn sample_row_bar(entry_id: VaultEntryId) -> RowBarMotionFrame {
    VAULT_MOTION.with(|cell| {
        let mut st = cell.borrow_mut();
        let active_before = !st.row_bar_spring.is_settled()
            || st.last_row_entry.is_some_and(|prev| prev != entry_id);
        let dt = VaultMotionState::elapsed_dt(&mut st.row_last_tick, active_before);
        let frame = st.sample_row_bar_dt(entry_id, dt);
        if !frame.is_animating {
            st.row_last_tick = None;
        }
        frame
    })
}

/// Samples the vault detail card sequence wave and toggle motion frame.
pub(crate) fn sample_detail_motion(entry_id: VaultEntryId, auto_submit: bool) -> DetailMotionFrame {
    VAULT_MOTION.with(|cell| {
        let mut st = cell.borrow_mut();
        let active_before = !st.seq_wave_spring.is_settled()
            || !st.enter_pulse_spring.is_settled()
            || !st.detail_toggle_spring.is_settled()
            || st.last_detail_entry.is_some_and(|prev| prev != entry_id)
            || st
                .last_detail_auto_submit
                .is_some_and(|prev| prev != auto_submit);
        let dt = VaultMotionState::elapsed_dt(&mut st.detail_last_tick, active_before);
        let frame = st.sample_detail_dt(entry_id, auto_submit, dt);
        if !frame.is_animating {
            st.detail_last_tick = None;
        }
        frame
    })
}

/// Samples the vault editor strength bar staggered wave and toggle motion frame.
pub(crate) fn sample_editor_motion(strength_level: u8, auto_submit: bool) -> EditorMotionFrame {
    VAULT_MOTION.with(|cell| {
        let mut st = cell.borrow_mut();
        let active_before = !st.editor_toggle_spring.is_settled()
            || st.strength_springs.iter().any(|s| !s.is_settled())
            || st.strength_delays.iter().any(|d| *d > 0.0)
            || st
                .last_strength_level
                .is_some_and(|prev| prev != strength_level.min(4))
            || st
                .last_editor_auto_submit
                .is_some_and(|prev| prev != auto_submit);
        let dt = VaultMotionState::elapsed_dt(&mut st.editor_last_tick, active_before);
        let frame = st.sample_editor_dt(strength_level, auto_submit, dt);
        if !frame.is_animating {
            st.editor_last_tick = None;
        }
        frame
    })
}

/// Zero-size invisible VSync frame driver attached ONLY while a vault spring is actively moving.
///
/// Requests the next animation frame via `window.request_animation_frame()` and stops completely
/// once every spring settles, guaranteeing 0 CPU overhead at rest.
pub(crate) fn vsync_frame_driver() -> AnyElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.request_animation_frame();
        },
    )
    .absolute()
    .size(px(0.0))
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_mercury_bar_pulses_up_and_settles_back_to_rest() {
        let mut motion = VaultMotionState::new(true);
        // First render settles immediately with zero animation frames.
        let initial = motion.sample_row_bar_dt(VaultEntryId(1), 0.0);
        assert!(!initial.is_animating);
        assert!((initial.height_px - MERCURY_BAR_REST_HEIGHT).abs() < 0.01);

        // Switching active entry launches upward mercury pulse (22 -> ~28 -> 22).
        let switched = motion.sample_row_bar_dt(VaultEntryId(2), 1.0 / 120.0);
        assert!(switched.is_animating);

        let mut peak = switched.height_px;
        let mut settled = false;
        for _ in 0..120 {
            let f = motion.sample_row_bar_dt(VaultEntryId(2), 1.0 / 120.0);
            peak = peak.max(f.height_px);
            if !f.is_animating {
                settled = true;
                assert!((f.height_px - MERCURY_BAR_REST_HEIGHT).abs() < 0.05);
                break;
            }
        }
        assert!(
            peak >= 25.0,
            "mercury bar should visibly pulse above rest height (peak={peak})"
        );
        assert!(settled, "mercury bar spring must settle to 0 CPU");
    }

    #[test]
    fn detail_sequence_wave_cascades_in_order_and_settles() {
        let mut motion = VaultMotionState::new(true);
        let init = motion.sample_detail_dt(VaultEntryId(10), true, 0.0);
        assert!(!init.is_animating);
        assert!((init.toggle_progress - 1.0).abs() < 0.01);

        // Switch entry -> staggered highlight wave travels step 0 -> 1 -> 2 -> 3.
        let mut peak_step_frame = [0usize; 4];
        let mut peak_step_val = [0.0_f32; 4];
        let mut settled = false;
        for frame_ix in 1..=140 {
            let f = motion.sample_detail_dt(VaultEntryId(11), false, 1.0 / 120.0);
            for s in 0..4 {
                if f.step_pulses[s] > peak_step_val[s] {
                    peak_step_val[s] = f.step_pulses[s];
                    peak_step_frame[s] = frame_ix;
                }
            }
            if !f.is_animating {
                settled = true;
                assert!(f.toggle_progress < 0.02);
                break;
            }
        }
        assert!(settled, "detail wave and toggle must settle cleanly");
        assert!(peak_step_val[0] > 0.7 && peak_step_val[3] > 0.7);
        assert!(
            peak_step_frame[0] < peak_step_frame[1]
                && peak_step_frame[1] < peak_step_frame[2]
                && peak_step_frame[2] < peak_step_frame[3],
            "sequence wave peaks must cascade sequentially: {peak_step_frame:?}"
        );
    }

    #[test]
    fn editor_strength_segments_rise_in_staggered_order_and_honor_reduce_motion() {
        let mut motion = VaultMotionState::new(true);
        let init = motion.sample_editor_dt(0, true, 0.0);
        assert!(!init.is_animating);
        assert_eq!(init.segment_fills, [0.0; 4]);

        // Jump from 0 -> 4 (e.g. clicking "Generate Strong Password"): staggered rise.
        let early = motion.sample_editor_dt(4, true, 0.04);
        assert!(early.is_animating);
        assert!(
            early.segment_fills[0] > early.segment_fills[2]
                && early.segment_fills[2] >= early.segment_fills[3],
            "earlier segments should lead later segments during stagger: {:?}",
            early.segment_fills
        );

        let mut settled = false;
        for _ in 0..140 {
            let f = motion.sample_editor_dt(4, true, 1.0 / 120.0);
            if !f.is_animating {
                settled = true;
                for fill in f.segment_fills {
                    assert!((fill - 1.0).abs() < 0.02);
                }
                break;
            }
        }
        assert!(settled, "strength springs must settle cleanly");

        // Reduce motion (smooth_enabled = false) snaps instantaneously in 0ms.
        let mut reduced = VaultMotionState::new(false);
        let _ = reduced.sample_editor_dt(0, false, 0.0);
        let snapped = reduced.sample_editor_dt(4, true, 0.0);
        assert!(!snapped.is_animating);
        assert_eq!(snapped.segment_fills, [1.0; 4]);
        assert!((snapped.toggle_progress - 1.0).abs() < 0.001);
    }
}
