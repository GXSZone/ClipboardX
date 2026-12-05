//! Dual/slim drawer morph animations, capsule expand/collapse transitions, and VSync frame stepping.

use std::time::Instant;

use clipboardx_model::{AppConfig, LayoutSpec, WindowPopupPosition};
use clipboardx_platform::{
    all_monitor_work_areas, apply_own_window_visual_bounds, begin_atomic_window_transition,
    cursor_monitor_work_area, cursor_screen_pos, flush_own_window_paint, is_cursor_over_own_window,
    move_own_window_visual_to, own_window_monitor_work_area, own_window_visual_rect,
    predict_clamped_visual_origin, resize_own_window_clamped,
};
use gpui_kit::{Context, Window};

use crate::history::DrawerTransitionVisual;
use crate::shell::capsule::{CAPSULE_IDLE_HEIGHT, CAPSULE_IDLE_WIDTH, CAPSULE_PULSE_MS};
use crate::shell::dock::{
    CapsulePlacement, ScreenRect, compute_capsule_collapse_plan, compute_panel_bounds_from_capsule,
};
use crate::shell::focus_arbiter::capture_caret_context;
use crate::shell::spring::{SpringConfig, SpringState};
use crate::shell::window_geometry::{
    PopupPositionInput, compute_drawer_expand_origin, compute_popup_visual_origin,
    compute_slim_collapse_target, resize_visual_window, sync_native_shadow_region_scaled,
    wait_for_render_advance,
};
use crate::shell::{
    ActivePage, AppWorkspaceView, CAPSULE_DOCK_MARGIN_LOGICAL, CAPSULE_IDLE_RADIUS,
    CAPSULE_OVERHANG_ALLOWANCE_LOGICAL, DOCK_MARGIN_LOGICAL, FloatingStage, window_shadow_margin,
};
use crate::theme::{
    MotionSpec, ThemePalette, ThemeSignature, ease_out_expo_cubic, lerp_f32, sync_component_theme,
};
/// Deferred native HWND action executed atomically when a closing `ShellMorphAnim` reaches `1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum MorphCompletion {
    None,
    /// Shrinks the native HWND to `(capsule_w, capsule_h)` at `target_vis_origin` and plays the
    /// landing settle bounce.
    ShrinkToCapsuleIdle {
        target_vis_origin: Option<(i32, i32)>,
        capsule_w: f32,
        capsule_h: f32,
    },
    /// Shrinks the native HWND to `(target_width, target_height)` at `target_origin` after a
    /// zero-reflow pure-GPU shell morph (covering `Dual -> Slim`, `Settings -> Slim`, and the
    /// edge case where a user widened slim beyond dual and toggles to dual).
    ShrinkToPanel {
        target_origin: Option<(i32, i32)>,
        target_width: f32,
        target_height: f32,
        apply_slim: Option<bool>,
    },
}

/// Continuous slim <-> dual drawer interpolation parameters carried by `ShellMorphAnim`.
#[derive(Debug, Clone, Copy)]
pub(super) struct FluidDrawerSpec {
    pub(super) from_open: f32,
    pub(super) to_open: f32,
    pub(super) slim_w: f32,
    pub(super) dual_w: f32,
}

/// Unified zero-reflow pure-GPU morph transition (`x`, `y`, `width`, `height`, `radius`, `opacity`)
/// shared across capsule <-> panel, slim <-> dual, and slim <-> settings transitions.
#[derive(Debug, Clone, Copy)]
pub(super) struct ShellMorphAnim {
    pub(super) from_x: f32,
    pub(super) from_y: f32,
    pub(super) from_w: f32,
    pub(super) from_h: f32,
    pub(super) from_r: f32,
    pub(super) to_x: f32,
    pub(super) to_y: f32,
    pub(super) to_w: f32,
    pub(super) to_h: f32,
    pub(super) to_r: f32,
    pub(super) inner_w: f32,
    pub(super) inner_h: f32,
    pub(super) fade_content: bool,
    pub(super) fluid_drawer: Option<FluidDrawerSpec>,
    pub(super) hold_at_start: bool,
    pub(super) glide_window: Option<((i32, i32), (i32, i32))>,
    pub(super) last_glide_pos: Option<(i32, i32)>,
    pub(super) completion: MorphCompletion,
    pub(super) spring: Option<SpringState>,
    pub(super) last_step_at: Instant,
    pub(super) started_at: Instant,
    pub(super) duration_ms: f32,
}

impl ShellMorphAnim {
    pub(super) fn raw_progress(&self, now: Instant) -> f32 {
        if self.hold_at_start {
            return 0.0;
        }
        (now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0 / self.duration_ms)
            .clamp(0.0, 1.0)
    }

    pub(super) fn is_closing_to_idle(&self) -> bool {
        matches!(self.completion, MorphCompletion::ShrinkToCapsuleIdle { .. })
    }

    /// Evaluates the current spring velocity (in normalized progress units/sec) for seamless
    /// momentum inheritance when reversing an in-flight drawer transition.
    pub(super) fn current_velocity(&self, now: Instant) -> f32 {
        if self.hold_at_start {
            return 0.0;
        }
        if let Some(mut spring) = self.spring {
            let dt = now
                .saturating_duration_since(self.last_step_at)
                .as_secs_f32();
            if dt > 0.0 {
                spring.step(dt);
            }
            return spring.velocity;
        }
        0.0
    }

    /// Advances the optional physical spring in-place up to `now` and returns the sampled frame.
    pub(super) fn advance(&mut self, now: Instant) -> (f32, f32, f32, f32, f32, f32, bool) {
        if self.hold_at_start {
            self.last_step_at = now;
            return (
                self.from_x,
                self.from_y,
                self.from_w,
                self.from_h,
                self.from_r,
                0.0,
                false,
            );
        }
        if let Some(spring) = self.spring.as_mut() {
            let dt = now
                .saturating_duration_since(self.last_step_at)
                .as_secs_f32()
                .min(1.0 / 30.0);
            self.last_step_at = now;
            let p = spring.step(dt).clamp(0.0, 1.0);
            let done = spring.is_settled()
                || now.saturating_duration_since(self.started_at).as_secs_f32() >= 0.7;
            return (
                lerp_f32(self.from_x, self.to_x, p),
                lerp_f32(self.from_y, self.to_y, p),
                lerp_f32(self.from_w, self.to_w, p),
                lerp_f32(self.from_h, self.to_h, p),
                lerp_f32(self.from_r, self.to_r, p),
                p,
                done,
            );
        }
        self.sample(now)
    }

    pub(super) fn sample(&self, now: Instant) -> (f32, f32, f32, f32, f32, f32, bool) {
        if self.hold_at_start {
            return (
                self.from_x,
                self.from_y,
                self.from_w,
                self.from_h,
                self.from_r,
                0.0,
                false,
            );
        }
        if let Some(mut spring) = self.spring {
            let dt = now
                .saturating_duration_since(self.last_step_at)
                .as_secs_f32()
                .min(1.0 / 30.0);
            let p = if dt > 0.0 {
                spring.step(dt).clamp(0.0, 1.0)
            } else {
                spring.position.clamp(0.0, 1.0)
            };
            let done = spring.is_settled()
                || now.saturating_duration_since(self.started_at).as_secs_f32() >= 0.7;
            return (
                lerp_f32(self.from_x, self.to_x, p),
                lerp_f32(self.from_y, self.to_y, p),
                lerp_f32(self.from_w, self.to_w, p),
                lerp_f32(self.from_h, self.to_h, p),
                lerp_f32(self.from_r, self.to_r, p),
                p,
                done,
            );
        }
        let raw = self.raw_progress(now);
        let p = ease_out_expo_cubic(raw);
        (
            lerp_f32(self.from_x, self.to_x, p),
            lerp_f32(self.from_y, self.to_y, p),
            lerp_f32(self.from_w, self.to_w, p),
            lerp_f32(self.from_h, self.to_h, p),
            lerp_f32(self.from_r, self.to_r, p),
            p,
            raw >= 1.0,
        )
    }

    pub(super) fn sample_drawer_visual(&self, now: Instant) -> Option<DrawerTransitionVisual> {
        let spec = self.fluid_drawer?;
        let (_, _, cur_w, _, _, p, _) = self.sample(now);
        Some(DrawerTransitionVisual {
            open: lerp_f32(spec.from_open, spec.to_open, p).clamp(0.0, 1.0),
            current_w: cur_w,
            slim_w: spec.slim_w,
            dual_w: spec.dual_w,
        })
    }
}

/// Bidirectional main-panel <-> settings page transition (`SpringConfig::fluid_gentle()`).
#[derive(Debug, Clone, Copy)]
pub(super) struct PageTransition {
    pub(super) to_settings: bool,
    pub(super) spring: SpringState,
    pub(super) last_step_at: Instant,
    pub(super) started_at: Instant,
}

impl PageTransition {
    pub(super) fn eased_progress(&self, now: Instant) -> f32 {
        let mut s = self.spring;
        let dt = now
            .saturating_duration_since(self.last_step_at)
            .as_secs_f32();
        if dt > 0.0 { s.step(dt) } else { s.position }
    }

    pub(super) fn advance(&mut self, now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_step_at)
            .as_secs_f32();
        self.spring.step(dt);
        self.last_step_at = now;
        self.spring.is_settled()
            || now.saturating_duration_since(self.started_at).as_secs_f32() >= 0.8
    }
}

/// Global 280ms theme color cross-fade.
#[derive(Debug, Clone)]
pub(super) struct ThemeTransition {
    pub(super) from: ThemePalette,
    pub(super) to: ThemePalette,
    pub(super) started_at: Instant,
    pub(super) duration_ms: f32,
}

impl AppWorkspaceView {
    pub(super) fn has_active_animations(&self) -> bool {
        self.shell_morph.is_some()
            || self.theme_transition.is_some()
            || self.page_transition.is_some()
            || self.capsule_hover_pop_start.is_some()
            || self.capsule_scale_spring.is_some()
            || !self.capsule_expand_spring.is_settled()
            || self.capsule_pulse_start.is_some()
            || self.capsule_badge_spring.is_some()
            || self.panel_reveal_spring.is_some()
    }

    /// Schedules a VSync-aligned `window.on_next_frame` callback to step active animations.
    pub(super) fn schedule_animation_frame(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.frame_scheduled || !self.has_active_animations() {
            return;
        }
        self.frame_scheduled = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                ws.frame_scheduled = false;
                ws.step_animations(window, cx);
            });
        });
    }

    /// Advances all active VSync shell animations, propagates interpolated theme state
    /// safely outside `render`, and executes completion transitions atomically.
    pub(super) fn step_animations(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let now = Instant::now();

        // 1. 280ms global theme palette cross-fade.
        if let Some(tr) = &self.theme_transition {
            let raw_t = (now.saturating_duration_since(tr.started_at).as_secs_f32() * 1000.0
                / tr.duration_ms)
                .clamp(0.0, 1.0);
            let eased = ease_out_expo_cubic(raw_t);
            let current = ThemePalette::lerp(&tr.from, &tr.to, eased);
            self.rendered_palette = current.clone();
            self.history
                .update(cx, |h, cx| h.set_animated_palette(current.clone(), cx));
            if let Some(settings) = &self.settings {
                settings.update(cx, |s, cx| s.set_animated_palette(current, cx));
            }
            if raw_t >= 1.0 {
                self.theme_transition = None;
            }
        }

        // 2. Unified zero-reflow GPU shell morph.
        if let Some(mut morph) = self.shell_morph {
            let (_, _, _, _, _, p, done) = morph.advance(now);
            if !done {
                if let Some(drawer_vis) = morph.sample_drawer_visual(now) {
                    self.history
                        .update(cx, |h, cx| h.set_drawer_transition(Some(drawer_vis), cx));
                }
                if let Some(((sx, sy), (ex, ey))) = morph.glide_window {
                    let gx = (sx as f32 + (ex - sx) as f32 * p).round() as i32;
                    let gy = (sy as f32 + (ey - sy) as f32 * p).round() as i32;
                    if morph.last_glide_pos != Some((gx, gy)) {
                        morph.last_glide_pos = Some((gx, gy));
                        let _ = move_own_window_visual_to(gx, gy);
                    }
                }
                self.shell_morph = Some(morph);
            } else {
                self.shell_morph = None;
                if morph.fluid_drawer.is_some() {
                    self.history
                        .update(cx, |h, cx| h.set_drawer_transition(None, cx));
                }
                match morph.completion {
                    MorphCompletion::None => {}
                    MorphCompletion::ShrinkToCapsuleIdle {
                        target_vis_origin,
                        capsule_w,
                        capsule_h,
                    } => {
                        self.geom_gen = self.geom_gen.wrapping_add(1);
                        let geom_token = self.geom_gen;
                        self.hover_open_task = None;
                        self.hover_expanded_panel = false;
                        self.is_focused = false;
                        self.pending_stage_transition = true;
                        self.locked_shell_rect =
                            Some((morph.to_x, morph.to_y, morph.to_w, morph.to_h));
                        self.locked_shell_hide_content = true;
                        self.capsule_hover_pop_start = None;
                        let pre_handoff_render = self.render_count;
                        let scale = window.scale_factor();
                        let win_handle = window.window_handle();
                        let phys_w = (capsule_w * scale).round() as i32;
                        let phys_h = (capsule_h * scale).round() as i32;
                        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                            if !wait_for_render_advance(
                                &this,
                                win_handle,
                                geom_token,
                                pre_handoff_render,
                                true,
                                cx,
                            )
                            .await
                            {
                                return;
                            }
                            let transition_guard = target_vis_origin.map(|(tx, ty)| {
                                begin_atomic_window_transition(tx, ty, phys_w, phys_h, true)
                            });
                            let mut still_valid = false;
                            let _ = this.update(cx, |ws, _| {
                                still_valid = ws.geom_gen == geom_token;
                            });
                            if !still_valid {
                                return;
                            }
                            sync_native_shadow_region_scaled(scale, CAPSULE_IDLE_RADIUS);
                            let placed = target_vis_origin.is_some_and(|(tx, ty)| {
                                apply_own_window_visual_bounds(tx, ty, phys_w, phys_h, Some(true))
                            });
                            let mut post_resize_baseline = 0u64;
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    if ws.geom_gen != geom_token {
                                        return;
                                    }
                                    if ws.page == ActivePage::Settings {
                                        ws.page = ActivePage::History;
                                    }
                                    ws.stage = FloatingStage::MiniCapsuleIdle;
                                    ws.locked_shell_rect = None;
                                    ws.locked_shell_hide_content = false;
                                    let is_free = matches!(
                                        ws.capsule_placement,
                                        CapsulePlacement::Free { .. }
                                    );
                                    ws.capsule_window_expanded = is_free;
                                    let init_t = if is_free { 1.0 } else { 0.0 };
                                    ws.capsule_expand_spring = SpringState::new(
                                        init_t,
                                        init_t,
                                        SpringConfig::popover_bounce(),
                                    );
                                    ws.capsule_expand_last_step = Instant::now();
                                    ws.capsule_scale_spring = None;
                                    if let Ok(mut sm) = ws.runtime.trigger_sm.lock() {
                                        sm.mark_hidden();
                                    }
                                    post_resize_baseline = ws.render_count;
                                    cx.notify();
                                });
                                if !placed {
                                    resize_visual_window(window, capsule_w, capsule_h);
                                }
                                window.refresh();
                            });
                            if placed
                                && !wait_for_render_advance(
                                    &this,
                                    win_handle,
                                    geom_token,
                                    post_resize_baseline,
                                    true,
                                    cx,
                                )
                                .await
                            {
                                return;
                            }
                            if let Some(guard) = transition_guard {
                                guard.finish_after_paint();
                            }
                            let cursor_still_on_capsule =
                                is_cursor_over_own_window().unwrap_or(false);
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    if ws.geom_gen != geom_token {
                                        return;
                                    }
                                    ws.pending_stage_transition = false;
                                    ws.is_pointer_over = cursor_still_on_capsule;
                                    ws.suppress_hover_until_leave = cursor_still_on_capsule;
                                    if !cursor_still_on_capsule {
                                        ws.hover_entered_at = None;
                                    }
                                    ws.schedule_animation_frame(window, cx);
                                    cx.notify();
                                });
                                window.refresh();
                            });
                        }));
                    }
                    MorphCompletion::ShrinkToPanel {
                        target_origin,
                        target_width,
                        target_height,
                        apply_slim,
                    } => {
                        self.geom_gen = self.geom_gen.wrapping_add(1);
                        let geom_token = self.geom_gen;
                        if let Some(slim_flag) = apply_slim {
                            self.history.update(cx, |h, cx| {
                                h.apply_slim_mode(slim_flag, window, cx);
                            });
                        }
                        self.pending_stage_transition = true;
                        self.locked_shell_rect =
                            Some((morph.to_x, morph.to_y, target_width, target_height));
                        self.locked_shell_hide_content = false;
                        let pre_handoff_render = self.render_count;
                        let scale = window.scale_factor();
                        let win_handle = window.window_handle();
                        let phys_w = (target_width * scale).round() as i32;
                        let phys_h = (target_height * scale).round() as i32;
                        let edge_margin_phys = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
                        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                            if !wait_for_render_advance(
                                &this,
                                win_handle,
                                geom_token,
                                pre_handoff_render,
                                true,
                                cx,
                            )
                            .await
                            {
                                return;
                            }
                            // Always freeze the final slim frame behind an atomic curtain while
                            // releasing `locked_shell_rect` and shrinking the native HWND; even
                            // when `to_x == 0`, clearing the lock before `SetWindowPos` would
                            // otherwise paint one wide frame that stretches the slim list card.
                            let transition_guard = target_origin.map(|(tx, ty)| {
                                begin_atomic_window_transition(tx, ty, phys_w, phys_h, true)
                            });
                            let mut still_valid = false;
                            let _ = this.update(cx, |ws, _| {
                                still_valid = ws.geom_gen == geom_token;
                            });
                            if !still_valid {
                                return;
                            }
                            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                            let placed = if let Some((tx, ty)) = target_origin {
                                apply_own_window_visual_bounds(tx, ty, phys_w, phys_h, None)
                            } else {
                                resize_own_window_clamped(phys_w, phys_h, None, edge_margin_phys)
                                    .is_some()
                            };
                            let mut post_resize_baseline = 0u64;
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    if ws.geom_gen != geom_token {
                                        return;
                                    }
                                    ws.locked_shell_rect = None;
                                    ws.locked_shell_hide_content = false;
                                    post_resize_baseline = ws.render_count;
                                    cx.notify();
                                });
                                if !placed {
                                    resize_visual_window(window, target_width, target_height);
                                }
                                window.refresh();
                            });
                            if placed
                                && !wait_for_render_advance(
                                    &this,
                                    win_handle,
                                    geom_token,
                                    post_resize_baseline,
                                    true,
                                    cx,
                                )
                                .await
                            {
                                return;
                            }
                            if let Some(guard) = transition_guard {
                                guard.finish_after_paint();
                            }
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    if ws.geom_gen != geom_token {
                                        return;
                                    }
                                    ws.pending_stage_transition = false;
                                    ws.schedule_animation_frame(window, cx);
                                    cx.notify();
                                });
                                window.refresh();
                            });
                        }));
                    }
                }
            }
        }

        // 3. Capsule micro animations.
        if let Some(s) = self.capsule_hover_pop_start
            && now.saturating_duration_since(s).as_secs_f32() * 1000.0
                >= MotionSpec::CAPSULE_HOVER_SPRING_MS
        {
            self.capsule_hover_pop_start = None;
        }
        if let Some((mut spring, last_at)) = self.capsule_scale_spring {
            let dt = now.saturating_duration_since(last_at).as_secs_f32();
            spring.step(dt);
            if spring.is_settled() {
                self.capsule_scale_spring = None;
            } else {
                self.capsule_scale_spring = Some((spring, now));
            }
        }
        if let Some(s) = self.capsule_pulse_start
            && now.saturating_duration_since(s).as_secs_f32() * 1000.0 >= CAPSULE_PULSE_MS
        {
            self.capsule_pulse_start = None;
            self.capsule_badge_spring = None;
            if self.stage == FloatingStage::MiniCapsuleIdle && !self.should_capsule_be_expanded() {
                self.sync_capsule_expanded_state(false, window, cx);
            }
        }
        if let Some((mut spring, last_at)) = self.capsule_badge_spring {
            let dt = now.saturating_duration_since(last_at).as_secs_f32();
            spring.step(dt);
            if spring.is_settled() {
                self.capsule_badge_spring = None;
            } else {
                self.capsule_badge_spring = Some((spring, now));
            }
        }
        if let Some((mut spring, last_at)) = self.panel_reveal_spring {
            let dt = now.saturating_duration_since(last_at).as_secs_f32();
            spring.step(dt);
            if spring.is_settled() {
                self.panel_reveal_spring = None;
            } else {
                self.panel_reveal_spring = Some((spring, now));
            }
        }
        if !self.capsule_expand_spring.is_settled() {
            let dt = now
                .saturating_duration_since(self.capsule_expand_last_step)
                .as_secs_f32();
            self.capsule_expand_spring.step(dt);
            self.capsule_expand_last_step = now;
            if self.capsule_expand_spring.is_settled()
                && self.capsule_expand_spring.target <= 0.01
                && self.stage == FloatingStage::MiniCapsuleIdle
                && self.capsule_window_expanded
                && matches!(self.capsule_placement, CapsulePlacement::Docked { .. })
            {
                self.apply_capsule_native_bounds(false, window);
                self.capsule_window_expanded = false;
            }
        }

        // 4. Main-panel <-> settings spring transition (`fluid_gentle`).
        if let Some(mut tr) = self.page_transition {
            if tr.advance(now) {
                self.page_transition = None;
                if !tr.to_settings && self.page == ActivePage::History {
                    self.settings = None;
                }
            } else {
                self.page_transition = Some(tr);
            }
        }

        if self.has_active_animations() {
            self.schedule_animation_frame(window, cx);
        }
        cx.notify();
    }

    pub(super) fn schedule_clamped_resize(
        &mut self,
        visual_w: f32,
        visual_h: f32,
        preferred_origin: Option<(i32, i32)>,
        record_settings_origin: bool,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let geom_token = self.cancel_pending_geometry();
        let scale = window.scale_factor();
        let win_handle = window.window_handle();
        let phys_w = (visual_w * scale).round() as i32;
        let phys_h = (visual_h * scale).round() as i32;
        let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
            let mut still_valid = false;
            let _ = this.update(cx, |ws, _| {
                still_valid = ws.geom_gen == geom_token;
            });
            if !still_valid {
                return;
            }
            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
            let settled = resize_own_window_clamped(phys_w, phys_h, preferred_origin, phys_margin);
            if settled.is_none() {
                let _ = win_handle.update(cx, |_, window, _| {
                    resize_visual_window(window, visual_w, visual_h);
                });
            }
            if record_settings_origin {
                let _ = this.update(cx, |ws, _| {
                    if ws.geom_gen == geom_token {
                        ws.settings_settled_origin = settled;
                    }
                });
            }
        }));
    }

    /// Performs a zero-reflow pure-GPU `ShellMorphAnim` drawer toggle between slim and dual-pane
    /// modes (`180ms`), supporting edge-docked atomic freeze-curtain handoffs, mid-animation
    /// seamless reversals, high-DPI exact physical metrics, and custom width preservation.
    pub fn toggle_compact_animated(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.page != ActivePage::History || self.stage != FloatingStage::FullPanel {
            return;
        }
        self.commit_user_resize_if_armed(window, cx);
        let now = Instant::now();
        let interrupted_morph = self.shell_morph.map(|m| (m, m.sample(now)));
        let target_slim = match interrupted_morph {
            Some((
                ShellMorphAnim {
                    completion:
                        MorphCompletion::ShrinkToPanel {
                            apply_slim: Some(true),
                            ..
                        },
                    ..
                },
                _,
            )) => false,
            Some((
                ShellMorphAnim {
                    completion:
                        MorphCompletion::ShrinkToPanel {
                            apply_slim: Some(false),
                            ..
                        },
                    ..
                },
                _,
            )) => true,
            _ => !self.history.read(cx).is_slim(),
        };

        let cfg = self.runtime.snapshot_config();
        let cur_h = self.current_visual_height(window);
        let scale = window.scale_factor().max(0.5);
        let win_handle = window.window_handle();
        let edge_margin_phys = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
        let dual_w = self.dual_width();
        let slim_w = self.slim_width();

        // Fast-path seamless reversal when clicking toggle mid-shrink.
        if let Some((m, (mx, my, mw, mh, mr, _, _))) = interrupted_morph
            && !m.hold_at_start
            && matches!(
                m.completion,
                MorphCompletion::ShrinkToPanel {
                    apply_slim: Some(_),
                    ..
                }
            )
        {
            let _ = self.cancel_pending_geometry();
            let target_w = m.from_w.max(mw);
            let total_span = (target_w - m.to_w).abs().max(1.0);
            let remaining_span = (target_w - mw).abs().max(1.0);
            let remaining_ratio = (remaining_span / total_span).clamp(0.38, 1.0);
            let from_open = m.sample_drawer_visual(now).map_or(0.5, |d| d.open);
            let spec_slim_w = m.fluid_drawer.map_or(slim_w, |f| f.slim_w);
            let old_span = (m.to_w - m.from_w).abs();
            let width_vel = -m.current_velocity(now) * old_span;
            let inherited_vel = (width_vel / remaining_span).clamp(-12.0, 12.0);
            let morph = ShellMorphAnim {
                from_x: mx,
                from_y: my,
                from_w: mw,
                from_h: mh,
                from_r: mr,
                to_x: 0.0,
                to_y: 0.0,
                to_w: target_w,
                to_h: cur_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: m.inner_w,
                inner_h: cur_h,
                fade_content: false,
                fluid_drawer: Some(FluidDrawerSpec {
                    from_open,
                    to_open: 1.0,
                    slim_w: spec_slim_w,
                    dual_w: target_w,
                }),
                hold_at_start: false,
                glide_window: None,
                last_glide_pos: None,
                completion: MorphCompletion::None,
                spring: Some(SpringState::with_velocity(
                    0.0,
                    1.0,
                    inherited_vel,
                    SpringConfig::drawer(),
                )),
                last_step_at: now,
                started_at: now,
                duration_ms: (MotionSpec::DRAWER_EXPAND_MS * remaining_ratio).max(70.0),
            };
            let initial_vis = morph.sample_drawer_visual(now);
            self.history
                .update(cx, |h, cx| h.set_drawer_transition(initial_vis, cx));
            self.shell_morph = Some(morph);
            self.schedule_animation_frame(window, cx);
            cx.notify();
            return;
        }

        let geom_token = self.cancel_pending_geometry();
        self.history.update(cx, |h, cx| {
            h.set_drawer_transition(None, cx);
            h.focus_panel_host(window, cx);
        });

        if !target_slim {
            let (pre_origin, phys_start_w, phys_start_h, start_slim_w) =
                Self::current_physical_visual_metrics(window, slim_w, cur_h, scale);
            let phys_w = (dual_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let work_area = own_window_monitor_work_area();

            if dual_w < start_slim_w - 0.5 && cfg.smooth_collapse_animation {
                let (target_origin, to_x, to_y) = if let Some(cur_origin) = pre_origin {
                    let (tx, ty, lx, ly) = compute_slim_collapse_target(
                        cur_origin,
                        None,
                        None,
                        work_area,
                        (phys_start_w, phys_w, phys_start_h, edge_margin_phys),
                        scale,
                    );
                    (Some((tx, ty)), lx, ly)
                } else {
                    (None, 0.0, 0.0)
                };
                self.pre_expand_origin = pre_origin;
                self.expanded_settled_origin = target_origin;
                let morph = ShellMorphAnim {
                    from_x: 0.0,
                    from_y: 0.0,
                    from_w: start_slim_w,
                    from_h: cur_h,
                    from_r: LayoutSpec::WINDOW_RADIUS,
                    to_x,
                    to_y,
                    to_w: dual_w,
                    to_h: cur_h,
                    to_r: LayoutSpec::WINDOW_RADIUS,
                    inner_w: start_slim_w,
                    inner_h: cur_h,
                    fade_content: false,
                    fluid_drawer: Some(FluidDrawerSpec {
                        from_open: 0.0,
                        to_open: 1.0,
                        slim_w: start_slim_w,
                        dual_w,
                    }),
                    hold_at_start: false,
                    glide_window: None,
                    last_glide_pos: None,
                    completion: MorphCompletion::ShrinkToPanel {
                        target_origin,
                        target_width: dual_w,
                        target_height: cur_h,
                        apply_slim: Some(false),
                    },
                    spring: Some(SpringState::new(0.0, 1.0, SpringConfig::drawer())),
                    last_step_at: now,
                    started_at: now,
                    duration_ms: MotionSpec::DRAWER_EXPAND_MS,
                };
                let initial_vis = morph.sample_drawer_visual(now);
                self.history.update(cx, |h, cx| {
                    h.apply_slim_mode(false, window, cx);
                    h.set_drawer_transition(initial_vis, cx);
                });
                self.shell_morph = Some(morph);
                self.schedule_animation_frame(window, cx);
                cx.notify();
                return;
            }

            self.pre_expand_origin = pre_origin;
            self.expanded_settled_origin = None;
            let animate = cfg.smooth_collapse_animation;
            let predicted = pre_origin
                .map(|origin| {
                    compute_drawer_expand_origin(
                        origin,
                        phys_start_w,
                        phys_w,
                        phys_start_h,
                        work_area,
                        edge_margin_phys,
                    )
                })
                .or_else(|| {
                    predict_clamped_visual_origin(phys_w, phys_h, pre_origin, edge_margin_phys)
                });
            let (raw_from_x, origin_shifted) = match (pre_origin, predicted) {
                (Some((px_x, px_y)), Some((sx, sy))) => (
                    (px_x - sx) as f32 / scale,
                    (px_x - sx).abs() > 1 || (px_y - sy).abs() > 1,
                ),
                _ => (0.0, false),
            };
            let max_local_x = (dual_w - start_slim_w).max(0.0);
            let from_x = raw_from_x.clamp(0.0, max_local_x);
            let from_y = 0.0;
            let needs_curtain = origin_shifted || from_x.abs() > 0.5;

            self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                let mut still_valid = false;
                let _ = this.update(cx, |ws, _| {
                    still_valid = ws.geom_gen == geom_token;
                });
                if !still_valid {
                    return;
                }

                let transition_guard = if needs_curtain {
                    pre_origin.map(|(px_x, px_y)| {
                        begin_atomic_window_transition(
                            px_x,
                            px_y,
                            phys_start_w,
                            phys_start_h,
                            false,
                        )
                    })
                } else {
                    None
                };
                let hold_at_start = transition_guard.as_ref().is_some_and(|g| g.is_active());
                let mut post_resize_baseline = 0u64;

                let _ = win_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        if ws.geom_gen != geom_token {
                            return;
                        }
                        ws.locked_shell_rect = None;
                        ws.locked_shell_hide_content = false;
                        ws.expanded_settled_origin = predicted;
                        let clamped_slim_w = start_slim_w.min(dual_w);
                        ws.history.update(cx, |h, cx| {
                            h.apply_slim_mode(false, window, cx);
                            if animate {
                                h.set_drawer_transition(
                                    Some(DrawerTransitionVisual {
                                        open: 0.0,
                                        current_w: clamped_slim_w,
                                        slim_w: clamped_slim_w,
                                        dual_w,
                                    }),
                                    cx,
                                );
                            } else {
                                h.set_drawer_transition(None, cx);
                            }
                        });
                        if animate {
                            ws.shell_morph = Some(ShellMorphAnim {
                                from_x,
                                from_y,
                                from_w: clamped_slim_w,
                                from_h: cur_h,
                                from_r: LayoutSpec::WINDOW_RADIUS,
                                to_x: 0.0,
                                to_y: 0.0,
                                to_w: dual_w,
                                to_h: cur_h,
                                to_r: LayoutSpec::WINDOW_RADIUS,
                                inner_w: dual_w,
                                inner_h: cur_h,
                                fade_content: false,
                                fluid_drawer: Some(FluidDrawerSpec {
                                    from_open: 0.0,
                                    to_open: 1.0,
                                    slim_w: clamped_slim_w,
                                    dual_w,
                                }),
                                hold_at_start,
                                glide_window: None,
                                last_glide_pos: None,
                                completion: MorphCompletion::None,
                                spring: Some(SpringState::new(0.0, 1.0, SpringConfig::drawer())),
                                last_step_at: Instant::now(),
                                started_at: Instant::now(),
                                duration_ms: MotionSpec::DRAWER_EXPAND_MS,
                            });
                        }
                        post_resize_baseline = ws.render_count;
                        cx.notify();
                    });
                    window.refresh();
                });

                sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                let placed = if let Some((sx, sy)) = predicted {
                    apply_own_window_visual_bounds(sx, sy, phys_w, phys_h, None)
                } else {
                    resize_own_window_clamped(phys_w, phys_h, pre_origin, edge_margin_phys)
                        .is_some()
                };
                if placed {
                    if !wait_for_render_advance(
                        &this,
                        win_handle,
                        geom_token,
                        post_resize_baseline,
                        true,
                        cx,
                    )
                    .await
                    {
                        return;
                    }
                } else {
                    let _ = win_handle.update(cx, |_, window, _| {
                        resize_visual_window(window, dual_w, cur_h);
                    });
                }

                if let Some(guard) = transition_guard {
                    guard.finish_after_paint();
                }

                let _ = win_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        if ws.geom_gen != geom_token {
                            return;
                        }
                        if let Some(morph) = ws.shell_morph.as_mut() {
                            let release_at = Instant::now();
                            morph.hold_at_start = false;
                            morph.started_at = release_at;
                            morph.last_step_at = release_at;
                        }
                        ws.schedule_animation_frame(window, cx);
                        cx.notify();
                    });
                    window.refresh();
                });
            }));
        } else {
            let (cur_origin, phys_dual_w, phys_cur_h, start_dual_w) =
                Self::current_physical_visual_metrics(window, dual_w, cur_h, scale);
            let phys_slim_w = (slim_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let work_area = own_window_monitor_work_area();
            let (target_origin, to_x, to_y) = if let Some(origin) = cur_origin {
                let (tx, ty, lx, ly) = compute_slim_collapse_target(
                    origin,
                    self.expanded_settled_origin,
                    self.pre_expand_origin,
                    work_area,
                    (phys_dual_w, phys_slim_w, phys_cur_h, edge_margin_phys),
                    scale,
                );
                (Some((tx, ty)), lx, ly)
            } else {
                (None, 0.0, 0.0)
            };
            self.pre_expand_origin = None;
            self.expanded_settled_origin = None;

            if !cfg.smooth_collapse_animation {
                self.pending_stage_transition = true;
                self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                    let mut still_valid = false;
                    let _ = this.update(cx, |ws, _| {
                        still_valid = ws.geom_gen == geom_token;
                    });
                    if !still_valid {
                        return;
                    }
                    let transition_guard = cur_origin.map(|(cx0, cy0)| {
                        begin_atomic_window_transition(cx0, cy0, phys_dual_w, phys_cur_h, false)
                    });
                    let mut post_resize_baseline = 0u64;
                    let _ = win_handle.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |ws, cx| {
                            if ws.geom_gen != geom_token {
                                return;
                            }
                            ws.history.update(cx, |h, cx| {
                                h.apply_slim_mode(true, window, cx);
                            });
                            post_resize_baseline = ws.render_count;
                            cx.notify();
                        });
                        window.refresh();
                    });
                    sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                    let placed = if let Some((tx, ty)) = target_origin {
                        apply_own_window_visual_bounds(tx, ty, phys_slim_w, phys_h, None)
                    } else {
                        resize_own_window_clamped(
                            phys_slim_w,
                            phys_h,
                            target_origin,
                            edge_margin_phys,
                        )
                        .is_some()
                    };
                    if placed {
                        if !wait_for_render_advance(
                            &this,
                            win_handle,
                            geom_token,
                            post_resize_baseline,
                            true,
                            cx,
                        )
                        .await
                        {
                            return;
                        }
                    } else {
                        let _ = win_handle.update(cx, |_, window, _| {
                            resize_visual_window(window, slim_w, cur_h);
                        });
                    }
                    if let Some(guard) = transition_guard {
                        guard.finish_after_paint();
                    }
                    let _ = win_handle.update(cx, |_, _, cx| {
                        let _ = this.update(cx, |ws, _| {
                            if ws.geom_gen == geom_token {
                                ws.pending_stage_transition = false;
                            }
                        });
                    });
                }));
                return;
            }

            let (from_x, from_y, from_w, from_h, from_r, from_open, duration_ms, inherited_vel) =
                match interrupted_morph {
                    Some((m, (mx, my, mw, mh, mr, _, _)))
                        if !m.hold_at_start && matches!(m.completion, MorphCompletion::None) =>
                    {
                        let total_span = (start_dual_w - slim_w).abs().max(1.0);
                        let remaining_span = (mw - slim_w).abs().max(1.0);
                        let remaining_ratio = (remaining_span / total_span).clamp(0.38, 1.0);
                        let cur_open = m.sample_drawer_visual(now).map_or(0.5, |d| d.open);
                        let old_span = (m.to_w - m.from_w).abs();
                        let vel = (-m.current_velocity(now) * old_span / remaining_span)
                            .clamp(-12.0, 12.0);
                        (
                            mx,
                            my,
                            mw,
                            mh,
                            mr,
                            cur_open,
                            (MotionSpec::DRAWER_COLLAPSE_MS * remaining_ratio).max(70.0),
                            vel,
                        )
                    }
                    _ => (
                        0.0,
                        0.0,
                        start_dual_w,
                        cur_h,
                        LayoutSpec::WINDOW_RADIUS,
                        1.0,
                        MotionSpec::DRAWER_COLLAPSE_MS,
                        0.0,
                    ),
                };

            let morph = ShellMorphAnim {
                from_x,
                from_y,
                from_w,
                from_h,
                from_r,
                to_x,
                to_y,
                to_w: slim_w,
                to_h: cur_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: start_dual_w,
                inner_h: cur_h,
                fade_content: false,
                fluid_drawer: Some(FluidDrawerSpec {
                    from_open,
                    to_open: 0.0,
                    slim_w,
                    dual_w: start_dual_w,
                }),
                hold_at_start: false,
                glide_window: None,
                last_glide_pos: None,
                completion: MorphCompletion::ShrinkToPanel {
                    target_origin,
                    target_width: slim_w,
                    target_height: cur_h,
                    apply_slim: Some(true),
                },
                spring: Some(SpringState::with_velocity(
                    0.0,
                    1.0,
                    inherited_vel,
                    SpringConfig::drawer(),
                )),
                last_step_at: now,
                started_at: now,
                duration_ms,
            };
            let initial_vis = morph.sample_drawer_visual(now);
            self.history
                .update(cx, |h, cx| h.set_drawer_transition(initial_vis, cx));
            self.shell_morph = Some(morph);
            self.schedule_animation_frame(window, cx);
            cx.notify();
        }
    }

    pub(super) fn start_page_transition(&mut self, to_settings: bool, cx: &mut Context<'_, Self>) {
        if !self.runtime.snapshot_config().smooth_collapse_animation {
            self.page_transition = None;
            if !to_settings && self.page == ActivePage::History {
                self.settings = None;
            }
            cx.notify();
            return;
        }
        let now = Instant::now();
        self.page_transition = Some(PageTransition {
            to_settings,
            spring: SpringState::new(0.0, 1.0, SpringConfig::fluid_gentle()),
            last_step_at: now,
            started_at: now,
        });
        cx.notify();
    }

    /// Triggers a `280ms` VSync-driven global `ThemePalette::lerp` cross-fade.
    pub(super) fn sync_theme_transition(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let cfg = self.runtime.snapshot_config();
        let next_sig = ThemeSignature::from_config(&cfg, window.appearance());
        if next_sig == self.active_theme_sig {
            return;
        }
        self.active_theme_sig = next_sig;
        let from = self.rendered_palette.clone();
        let to = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&to, Some(window), cx);

        self.theme_transition = Some(ThemeTransition {
            from,
            to,
            started_at: Instant::now(),
            duration_ms: MotionSpec::THEME_CROSSFADE_MS,
        });
        self.schedule_animation_frame(window, cx);
        cx.notify();
    }

    /// Smoothly morphs the active floating panel (`328x420` slim or `680x420` dual) directly
    /// into the `38x58` vertical oval mini-capsule (`220ms` zero-reflow GPU morph + landing bounce).
    pub fn enter_mini_capsule_idle(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.stage == FloatingStage::MiniCapsuleIdle {
            return;
        }
        if self.shell_morph.is_some_and(|m| m.is_closing_to_idle()) {
            return;
        }
        self.commit_user_resize_if_armed(window, cx);
        self.is_focused = false;
        self.hover_open_task = None;
        self.hover_entered_at = None;
        self.hover_left_at = None;
        self.suppress_hover_until_leave = self.is_pointer_over;
        self.capsule_hover_pop_start = None;
        self.page_transition = None;
        let prev_morph = self.shell_morph;
        let _ = self.cancel_pending_geometry();
        self.history.update(cx, |h, cx| {
            h.set_drawer_transition(None, cx);
            h.focus_panel_host(window, cx);
        });
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_hidden();
        }

        let now = Instant::now();
        let scale = window.scale_factor().max(0.5);
        let cur_h = self.current_visual_height(window);
        let fallback_w = if self.page == ActivePage::Settings || !self.history.read(cx).is_slim() {
            self.dual_width()
        } else {
            self.slim_width()
        };
        let actual_w = f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0;
        let cur_w =
            if (AppConfig::SLIM_WIDTH_MIN..=AppConfig::DUAL_WIDTH_MAX + 4.0).contains(&actual_w) {
                actual_w
            } else {
                fallback_w
            };
        let (from_x, from_y, from_w, from_h, from_r) = if let Some(m) = prev_morph {
            let (cx_loc, cy_loc, cw, ch, cr, _, _) = m.sample(now);
            (cx_loc, cy_loc, cw, ch, cr)
        } else {
            (0.0, 0.0, cur_w, cur_h, LayoutSpec::WINDOW_RADIUS)
        };

        let phys_cap_margin = (CAPSULE_DOCK_MARGIN_LOGICAL * scale).round() as i32;
        let phys_overhang = (CAPSULE_OVERHANG_ALLOWANCE_LOGICAL * scale).round() as i32;
        let (default_cap_w, default_cap_h) = self.capsule_placement.capsule_logical_size();

        let (target_vis_origin, to_x, to_y, cap_w, cap_h, glide_window) =
            if let (Some(panel_rect), Some(work)) =
                (own_window_visual_rect(), own_window_monitor_work_area())
            {
                let plan = compute_capsule_collapse_plan(
                    ScreenRect::from_tuple(panel_rect),
                    ScreenRect::from_tuple(work),
                    self.capsule_placement,
                    phys_cap_margin,
                    phys_overhang,
                    scale,
                );
                self.capsule_placement = plan.updated_placement;
                (
                    Some((plan.cap_x, plan.cap_y)),
                    plan.to_local_x,
                    plan.to_local_y,
                    plan.cap_logical_w,
                    plan.cap_logical_h,
                    plan.glide_window,
                )
            } else {
                (
                    None,
                    cur_w - default_cap_w,
                    (cur_h - default_cap_h) * 0.5,
                    default_cap_w,
                    default_cap_h,
                    None,
                )
            };

        let smooth = self.runtime.snapshot_config().smooth_collapse_animation;
        self.shell_morph = Some(ShellMorphAnim {
            from_x,
            from_y,
            from_w,
            from_h,
            from_r,
            to_x,
            to_y,
            to_w: cap_w,
            to_h: cap_h,
            to_r: CAPSULE_IDLE_RADIUS,
            inner_w: cur_w,
            inner_h: cur_h,
            fade_content: true,
            fluid_drawer: None,
            hold_at_start: false,
            glide_window,
            last_glide_pos: glide_window.map(|(start, _)| start),
            completion: MorphCompletion::ShrinkToCapsuleIdle {
                target_vis_origin,
                capsule_w: cap_w,
                capsule_h: cap_h,
            },
            spring: smooth.then(|| SpringState::new(0.0, 1.0, SpringConfig::shell_morph())),
            last_step_at: now,
            started_at: now,
            duration_ms: if smooth {
                MotionSpec::CAPSULE_COLLAPSE_MS
            } else {
                1.0
            },
        });
        self.schedule_animation_frame(window, cx);
        cx.notify();
    }

    /// Expands cleanly from the `38x58` mini-capsule directly into the full slim (`328x420`)
    /// or dual-pane (`680x420`) floating panel using exact local `(from_x, from_y) -> (0, 0)`
    /// coordinates pre-committed prior to `SetWindowPos`, eliminating any first-frame flash.
    pub fn restore_full_panel(
        &mut self,
        allow_expand: bool,
        from_hover: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let now = Instant::now();
        if !from_hover {
            self.is_focused = true;
            if self.stage != FloatingStage::FullPanel {
                self.hover_expanded_panel = false;
            }
        }
        self.hover_entered_at = None;
        self.hover_left_at = None;
        self.capsule_hover_pop_start = None;
        self.capsule_scale_spring = None;

        if allow_expand
            && self.stage == FloatingStage::FullPanel
            && (self.shell_morph.is_some_and(|m| m.is_closing_to_idle())
                || self.locked_shell_rect.is_some())
        {
            self.suppress_hover_until_leave = false;
            let (cx_loc, cy_loc, cw, ch, cr) = if let Some(m) = self.shell_morph {
                let (x, y, w, h, r, _, _) = m.sample(now);
                (x, y, w, h, r)
            } else if let Some((lx, ly, lw, lh)) = self.locked_shell_rect {
                (lx, ly, lw, lh, CAPSULE_IDLE_RADIUS)
            } else {
                (
                    0.0,
                    0.0,
                    CAPSULE_IDLE_WIDTH,
                    CAPSULE_IDLE_HEIGHT,
                    CAPSULE_IDLE_RADIUS,
                )
            };
            let _ = self.cancel_pending_geometry();
            if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                sm.mark_shown();
            }
            let target_w = if self.page == ActivePage::Settings || !self.history.read(cx).is_slim()
            {
                self.dual_width()
            } else {
                self.slim_width()
            };
            let target_h = self.base_height_for_monitor(window.scale_factor());
            if from_hover {
                self.hover_expanded_panel = true;
            }
            let smooth = self.runtime.snapshot_config().smooth_collapse_animation;
            self.shell_morph = Some(ShellMorphAnim {
                from_x: cx_loc,
                from_y: cy_loc,
                from_w: cw,
                from_h: ch,
                from_r: cr,
                to_x: 0.0,
                to_y: 0.0,
                to_w: target_w,
                to_h: target_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: target_w,
                inner_h: target_h,
                fade_content: true,
                fluid_drawer: None,
                hold_at_start: false,
                glide_window: None,
                last_glide_pos: None,
                completion: MorphCompletion::None,
                spring: smooth.then(|| SpringState::new(0.0, 1.0, SpringConfig::shell_morph())),
                last_step_at: now,
                started_at: now,
                duration_ms: if smooth {
                    MotionSpec::FULL_EXPAND_MS
                } else {
                    1.0
                },
            });
            self.schedule_animation_frame(window, cx);
            cx.notify();
            return;
        }

        let was_standby = self.stage != FloatingStage::FullPanel;
        if !was_standby || !allow_expand || self.pending_stage_transition {
            cx.notify();
            return;
        }

        let geom_token = self.cancel_pending_geometry();
        self.pending_stage_transition = true;
        self.hover_expanded_panel = from_hover;
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_shown();
        }

        let (start_w, start_h) = self
            .capsule_placement
            .logical_size_for_state(self.capsule_window_expanded);
        let start_r = CAPSULE_IDLE_RADIUS;

        let target_w = if self.page == ActivePage::Settings || !self.history.read(cx).is_slim() {
            self.dual_width()
        } else {
            self.slim_width()
        };
        let scale = window.scale_factor().max(0.5);
        let target_h = self.base_height_for_monitor(scale);
        let win_handle = window.window_handle();
        let phys_w = (target_w * scale).round() as i32;
        let phys_h = (target_h * scale).round() as i32;
        let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;

        let cfg = self.runtime.snapshot_config();
        let all_monitors = all_monitor_work_areas();
        let (caret_rect, caret_work_area) = capture_caret_context(cfg.popup_position);
        let (target_panel_origin, from_x, from_y) = if !from_hover
            && cfg.popup_position != WindowPopupPosition::AutoEdge
            && let Some((px_x, px_y)) = compute_popup_visual_origin(PopupPositionInput {
                mode: cfg.popup_position,
                phys_w,
                phys_h,
                margin: phys_margin,
                cursor_pos: cursor_screen_pos(),
                cursor_work_area: cursor_monitor_work_area(),
                caret_rect,
                caret_work_area,
                remembered_origin: cfg.remembered_window_origin,
                fallback_work_area: own_window_monitor_work_area(),
                all_work_areas: &all_monitors,
            }) {
            (Some((px_x, px_y)), 0.0, 0.0)
        } else if let (Some(cap_rect), Some(work)) =
            (own_window_visual_rect(), own_window_monitor_work_area())
        {
            let (px_x, px_y, new_free_offset) = compute_panel_bounds_from_capsule(
                ScreenRect::from_tuple(cap_rect),
                ScreenRect::from_tuple(work),
                self.capsule_placement,
                self.free_capsule_panel_offset,
                phys_w,
                phys_h,
                phys_margin,
            );
            if new_free_offset.is_some() {
                self.free_capsule_panel_offset = new_free_offset;
            }
            let lx = (cap_rect.0 - px_x) as f32 / scale;
            let ly = (cap_rect.1 - px_y) as f32 / scale;
            (Some((px_x, px_y)), lx, ly)
        } else {
            (None, 0.0, 0.0)
        };

        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
            let mut still_valid = false;
            let _ = win_handle.update(cx, |_, _, cx| {
                let _ = this.update(cx, |ws, cx| {
                    if ws.geom_gen != geom_token {
                        return;
                    }
                    still_valid = true;
                    ws.pending_stage_transition = false;
                    ws.locked_shell_rect = None;
                    ws.capsule_window_expanded = false;
                    ws.capsule_expand_spring =
                        SpringState::new(0.0, 0.0, SpringConfig::popover_bounce());
                    ws.stage = FloatingStage::FullPanel;
                    if ws.page == ActivePage::History && ws.history_snapshot_dirty {
                        ws.history_snapshot_dirty = false;
                        ws.history.update(cx, |h, cx| h.refresh_items(cx));
                    }
                    let smooth = ws.runtime.snapshot_config().smooth_collapse_animation;
                    ws.shell_morph = Some(ShellMorphAnim {
                        from_x,
                        from_y,
                        from_w: start_w,
                        from_h: start_h,
                        from_r: start_r,
                        to_x: 0.0,
                        to_y: 0.0,
                        to_w: target_w,
                        to_h: target_h,
                        to_r: LayoutSpec::WINDOW_RADIUS,
                        inner_w: target_w,
                        inner_h: target_h,
                        fade_content: true,
                        fluid_drawer: None,
                        hold_at_start: smooth,
                        glide_window: None,
                        last_glide_pos: None,
                        completion: MorphCompletion::None,
                        spring: smooth
                            .then(|| SpringState::new(0.0, 1.0, SpringConfig::shell_morph())),
                        last_step_at: Instant::now(),
                        started_at: Instant::now(),
                        duration_ms: if smooth {
                            MotionSpec::FULL_EXPAND_MS
                        } else {
                            1.0
                        },
                    });
                });
            });
            if !still_valid {
                return;
            }

            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
            let placed = if let Some((px_x, px_y)) = target_panel_origin {
                apply_own_window_visual_bounds(px_x, px_y, phys_w, phys_h, None)
            } else {
                resize_own_window_clamped(phys_w, phys_h, None, phys_margin).is_some()
            };
            if placed {
                flush_own_window_paint();
            } else {
                let _ = win_handle.update(cx, |_, window, _| {
                    resize_visual_window(window, target_w, target_h);
                });
            }

            let _ = win_handle.update(cx, |_, window, cx| {
                let mut active_gen = false;
                let _ = this.update(cx, |ws, cx| {
                    if ws.geom_gen != geom_token {
                        return;
                    }
                    active_gen = true;
                    if let Some(morph) = ws.shell_morph.as_mut() {
                        let release_at = Instant::now();
                        morph.hold_at_start = false;
                        morph.started_at = release_at;
                        morph.last_step_at = release_at;
                    }
                    if !from_hover {
                        if ws.page == ActivePage::Settings {
                            if let Some(settings) = &ws.settings {
                                settings.update(cx, |s, cx| s.focus_self(window, cx));
                            }
                        } else {
                            ws.history
                                .update(cx, |h, cx| h.focus_panel_host(window, cx));
                        }
                    } else if ws.page == ActivePage::History {
                        ws.history
                            .update(cx, |h, cx| h.focus_panel_host(window, cx));
                    }
                    ws.schedule_animation_frame(window, cx);
                    cx.notify();
                });
                if active_gen && !from_hover {
                    window.activate_window();
                }
                if active_gen {
                    window.refresh();
                }
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::shell::dock::CapsulePlacement;

    #[test]
    fn shell_morph_interpolates_offsets_dimensions_and_radius_smoothly() {
        let start = Instant::now();
        let morph = ShellMorphAnim {
            from_x: 145.0,
            from_y: 181.0,
            from_w: CAPSULE_IDLE_WIDTH,
            from_h: CAPSULE_IDLE_HEIGHT,
            from_r: CAPSULE_IDLE_RADIUS,
            to_x: 0.0,
            to_y: 0.0,
            to_w: LayoutSpec::WINDOW_SLIM_WIDTH,
            to_h: LayoutSpec::WINDOW_HEIGHT,
            to_r: LayoutSpec::WINDOW_RADIUS,
            inner_w: LayoutSpec::WINDOW_SLIM_WIDTH,
            inner_h: LayoutSpec::WINDOW_HEIGHT,
            fade_content: true,
            fluid_drawer: None,
            hold_at_start: false,
            glide_window: None,
            last_glide_pos: None,
            completion: MorphCompletion::None,
            spring: None,
            last_step_at: start,
            started_at: start,
            duration_ms: MotionSpec::FULL_EXPAND_MS,
        };

        let (x0, y0, w0, h0, r0, p0, done0) = morph.sample(start);
        assert_eq!(
            (x0, y0, w0, h0, r0, p0, done0),
            (
                145.0,
                181.0,
                CAPSULE_IDLE_WIDTH,
                CAPSULE_IDLE_HEIGHT,
                CAPSULE_IDLE_RADIUS,
                0.0,
                false
            )
        );

        let (xm, ym, wm, hm, rm, pm, donem) = morph.sample(start + Duration::from_millis(90));
        assert!(xm > 0.0 && xm < 145.0);
        assert!(ym > 0.0 && ym < 181.0);
        assert!(wm > CAPSULE_IDLE_WIDTH && wm < LayoutSpec::WINDOW_SLIM_WIDTH);
        assert!(hm > CAPSULE_IDLE_HEIGHT && hm < LayoutSpec::WINDOW_HEIGHT);
        assert!(rm > CAPSULE_IDLE_RADIUS && rm < LayoutSpec::WINDOW_RADIUS);
        assert!(pm > 0.85 && pm < 1.0);
        assert!(!donem);

        let (x1, y1, w1, h1, r1, p1, done1) = morph.sample(start + Duration::from_millis(240));
        assert_eq!(
            (x1, y1, w1, h1, r1, p1, done1),
            (
                0.0,
                0.0,
                LayoutSpec::WINDOW_SLIM_WIDTH,
                LayoutSpec::WINDOW_HEIGHT,
                LayoutSpec::WINDOW_RADIUS,
                1.0,
                true
            )
        );
    }

    #[test]
    fn free_mid_screen_capsule_expand_and_collapse_preserve_exact_pixel_continuity() {
        let work = ScreenRect::from_tuple((0, 0, 1920, 1040));
        let cap_rect = ScreenRect::from_tuple((1820, 60, 1864, 126));
        let placement = CapsulePlacement::Free {
            vis_x: 1820,
            vis_y: 60,
        };
        let (px_x, px_y, offset) =
            compute_panel_bounds_from_capsule(cap_rect, work, placement, None, 716, 460, 12);
        assert_eq!((px_x, px_y), (1192, 12));
        assert_eq!(offset, Some((628, 48)));
        assert_eq!(px_x + 628, cap_rect.left);
        assert_eq!(px_y + 48, cap_rect.top);

        let plan = compute_capsule_collapse_plan(
            ScreenRect::from_tuple((1192, 12, 1908, 472)),
            work,
            placement,
            10,
            16,
            1.0,
        );
        assert_eq!((plan.cap_x, plan.cap_y), (1820, 60));
        assert_eq!((plan.to_local_x, plan.to_local_y), (628.0, 48.0));
        assert!(plan.glide_window.is_none());
    }

    #[test]
    fn distant_panel_glides_smoothly_into_docked_capsule_with_zero_end_jump() {
        let work = ScreenRect::from_tuple((0, 0, 1920, 1040));
        let centered_panel = ScreenRect::from_tuple((796, 310, 1138, 770));
        let placement = CapsulePlacement::default();
        let plan = compute_capsule_collapse_plan(centered_panel, work, placement, 10, 16, 1.0);
        assert_eq!(plan.cap_x, 1920 - 16 - 10);
        assert!(plan.glide_window.is_some());
        if let Some(((sx, sy), (ex, ey))) = plan.glide_window {
            assert_eq!((sx, sy), (796, 310));
            assert_eq!(ex + plan.to_local_x.round() as i32, plan.cap_x);
            assert_eq!(ey + plan.to_local_y.round() as i32, plan.cap_y);
        }
    }

    #[test]
    fn shell_morph_hold_at_start_pins_first_frame_until_released() {
        let start = Instant::now();
        let mut morph = ShellMorphAnim {
            from_x: 352.0,
            from_y: 0.0,
            from_w: 328.0,
            from_h: 420.0,
            from_r: LayoutSpec::WINDOW_RADIUS,
            to_x: 0.0,
            to_y: 0.0,
            to_w: 680.0,
            to_h: 420.0,
            to_r: LayoutSpec::WINDOW_RADIUS,
            inner_w: 680.0,
            inner_h: 420.0,
            fade_content: false,
            fluid_drawer: None,
            hold_at_start: true,
            glide_window: None,
            last_glide_pos: None,
            completion: MorphCompletion::None,
            spring: None,
            last_step_at: start,
            started_at: start,
            duration_ms: MotionSpec::DRAWER_EXPAND_MS,
        };

        let held = morph.sample(start + Duration::from_millis(500));
        assert_eq!(
            held,
            (
                352.0,
                0.0,
                328.0,
                420.0,
                LayoutSpec::WINDOW_RADIUS,
                0.0,
                false
            )
        );

        morph.hold_at_start = false;
        let finished = morph.sample(start + Duration::from_millis(500));
        assert_eq!(
            finished,
            (0.0, 0.0, 680.0, 420.0, LayoutSpec::WINDOW_RADIUS, 1.0, true)
        );
    }
}
