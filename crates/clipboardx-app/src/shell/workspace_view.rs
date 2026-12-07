//! Unified floating workspace view hosting the history panel, inline settings center,
//! docked mini-capsule chrome, borderless resize handles, and blind-drag handling.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use clipboardx_model::{AppConfig, CapsuleExpandTrigger, LayoutSpec, SettingsTab};
use clipboardx_platform::{
    WindowResizeEdge, apply_own_window_visual_bounds, begin_atomic_window_transition,
    cursor_screen_pos, is_cursor_over_own_window, move_own_window_visual_to,
    own_window_monitor_work_area, own_window_visual_origin, own_window_visual_rect,
    predict_clamped_visual_origin, resize_own_window_clamped,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, CursorStyle, Entity, Image, MouseButton, Render, ResizeEdge, Task,
    Window, div, px,
};

use crate::history::HistoryPanel;
use crate::icons::{BlindDragTracker, is_blind_dragging, reset_blind_drag_click_guard};
use crate::settings::SettingsView;
use crate::shell::capsule::{
    CAPSULE_PULSE_MS, capsule_liquid_glass_style, render_idle_mini_capsule,
};
use crate::shell::dock::{
    CapsulePlacement, DragVelocityTracker, ScreenRect,
    compute_capsule_snap_after_drag_with_velocity, snap_to_physical_px,
    update_placement_after_panel_drag,
};
use crate::shell::layout_transition::{
    MorphCompletion, PageTransition, ShellMorphAnim, ThemeTransition,
};
use crate::shell::policy;
use crate::shell::spring::{SpringConfig, SpringState};
use crate::shell::window_geometry::{
    clamp_height_to_work_area, compute_drawer_expand_origin, compute_slim_collapse_target,
    resize_visual_window, sync_native_shadow_region, sync_native_shadow_region_scaled,
    wait_for_render_advance,
};
use crate::shell::{
    ActivePage, CAPSULE_DOCK_MARGIN_LOGICAL, CAPSULE_IDLE_RADIUS, CAPSULE_LEAVE_COLLAPSE_MS,
    CAPSULE_SNAP_THRESHOLD_LOGICAL, DOCK_MARGIN_LOGICAL, FloatingStage, ShellAction,
    USER_RESIZE_ARMED, window_shadow_margin,
};
use crate::state::AppRuntime;
use crate::theme::{
    MotionSpec, ThemePalette, ThemeSignature, lerp_f32, spring_overshoot, sync_component_theme,
};
/// Unified single floating window workspace hosting the 3 clean window forms:
/// 1. Pure-icon floating mini-capsule (`38x58`)
/// 2. Full slim single-column panel (`328x420`)
/// 3. Full dual-pane panel & Settings center (`680x420`)
///
/// All stage transitions share the unified zero-reflow VSync GPU morph architecture.
pub struct AppWorkspaceView {
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) on_action: Rc<dyn Fn(ShellAction)>,
    pub(super) page: ActivePage,
    pub(super) stage: FloatingStage,
    pub(super) capsule_expand_trigger: CapsuleExpandTrigger,
    pub(super) window_pinned: bool,
    pub(super) hover_expanded_panel: bool,
    pub(super) capsule_placement: CapsulePlacement,
    pub(super) free_capsule_panel_offset: Option<(i32, i32)>,
    pub(super) history_snapshot_dirty: bool,
    pub(super) was_slim_before_settings: bool,
    pub(super) pre_settings_origin: Option<(i32, i32)>,
    pub(super) settings_settled_origin: Option<(i32, i32)>,
    pub(super) pre_expand_origin: Option<(i32, i32)>,
    pub(super) expanded_settled_origin: Option<(i32, i32)>,
    pub(super) is_focused: bool,
    pub(super) is_pointer_over: bool,
    pub(super) hover_entered_at: Option<Instant>,
    pub(super) hover_left_at: Option<Instant>,
    pub(super) suppress_hover_until_leave: bool,
    pub(super) history: Entity<HistoryPanel>,
    pub(super) settings: Option<Entity<SettingsView>>,
    pub(super) drag: BlindDragTracker,
    pub(super) drag_velocity: DragVelocityTracker,

    pub(super) window_geom_task: Option<Task<()>>,
    pub(super) hover_open_task: Option<Task<()>>,
    pub(super) geom_gen: u64,
    pub(super) render_count: u64,
    pub(super) pending_stage_transition: bool,
    pub(super) locked_shell_rect: Option<(f32, f32, f32, f32)>,
    pub(super) locked_shell_hide_content: bool,
    pub(super) last_observed_visual_height: f32,
    pub(super) pending_height_persist: Option<f32>,
    pub(super) last_observed_visual_width: f32,
    pub(super) last_observed_width_is_slim: bool,
    pub(super) pending_width_persist: Option<(bool, f32)>,
    pub(super) frame_scheduled: bool,

    pub(super) shell_morph: Option<ShellMorphAnim>,
    pub(super) capsule_hover_pop_start: Option<Instant>,
    pub(super) capsule_scale_spring: Option<(SpringState, Instant)>,
    pub(super) capsule_pulse_start: Option<Instant>,

    pub(super) active_theme_sig: ThemeSignature,
    pub(super) active_ui_scale_percent: u16,
    pub(super) rendered_palette: ThemePalette,
    pub(super) theme_transition: Option<ThemeTransition>,

    pub(super) page_transition: Option<PageTransition>,
}

impl AppWorkspaceView {
    pub(super) fn new(
        runtime: Rc<AppRuntime>,
        on_action: Rc<dyn Fn(ShellAction)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let cfg = runtime.snapshot_config();
        let active_theme_sig = ThemeSignature::from_config(&cfg, window.appearance());
        let rendered_palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&rendered_palette, Some(window), cx);

        let history_rt = Rc::clone(&runtime);
        let action_for_panel = Rc::clone(&on_action);
        let history = cx.new(|cx| {
            HistoryPanel::new(
                history_rt,
                Rc::new(move |req| action_for_panel(ShellAction::Panel(req))),
                window,
                cx,
            )
        });

        Self {
            runtime,
            on_action,
            page: ActivePage::History,
            stage: FloatingStage::FullPanel,
            capsule_expand_trigger: cfg.capsule_expand_trigger,
            window_pinned: false,
            hover_expanded_panel: false,
            capsule_placement: CapsulePlacement::default(),
            free_capsule_panel_offset: None,
            history_snapshot_dirty: false,
            was_slim_before_settings: false,
            pre_settings_origin: None,
            settings_settled_origin: None,
            pre_expand_origin: None,
            expanded_settled_origin: None,
            is_focused: true,
            is_pointer_over: false,
            hover_entered_at: None,
            hover_left_at: None,
            suppress_hover_until_leave: false,
            history,
            settings: None,
            drag: BlindDragTracker,
            drag_velocity: DragVelocityTracker::new(),
            window_geom_task: None,
            hover_open_task: None,
            geom_gen: 0,
            render_count: 0,
            pending_stage_transition: false,
            locked_shell_rect: None,
            locked_shell_hide_content: false,
            last_observed_visual_height: cfg.effective_window_height(),
            pending_height_persist: None,
            last_observed_visual_width: if cfg.is_compact_mode {
                cfg.effective_slim_width()
            } else {
                cfg.effective_dual_width()
            },
            last_observed_width_is_slim: cfg.is_compact_mode,
            pending_width_persist: None,
            frame_scheduled: false,
            shell_morph: None,
            capsule_hover_pop_start: None,
            capsule_scale_spring: None,
            capsule_pulse_start: None,
            active_theme_sig,
            active_ui_scale_percent: cfg.normalized_ui_scale_percent(),
            rendered_palette,
            theme_transition: None,
            page_transition: None,
        }
    }

    pub fn is_on_settings(&self) -> bool {
        self.page == ActivePage::Settings
    }

    /// Creates a standalone workspace view without a resident `ShellController`
    /// for `--smoke-test` startup checks and headless GPUI UI tests.
    pub(crate) fn new_standalone(
        runtime: Rc<AppRuntime>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::new(runtime, Rc::new(|_| {}), window, cx)
    }

    #[cfg(test)]
    pub(crate) fn test_history(&self) -> Entity<HistoryPanel> {
        self.history.clone()
    }

    pub(super) fn dual_width(&self) -> f32 {
        self.runtime.snapshot_config().effective_dual_width()
    }

    pub(super) fn slim_width(&self) -> f32 {
        self.runtime.snapshot_config().effective_slim_width()
    }

    pub(super) fn base_height(&self) -> f32 {
        self.runtime.snapshot_config().effective_window_height()
    }

    pub(super) fn base_height_for_monitor(&self, scale: f32) -> f32 {
        clamp_height_to_work_area(self.base_height(), own_window_monitor_work_area(), scale)
    }

    pub fn take_pending_height_persist(&mut self) -> Option<f32> {
        self.pending_height_persist.take()
    }

    pub fn take_pending_width_persist(&mut self) -> Option<(bool, f32)> {
        self.pending_width_persist.take()
    }

    pub fn is_window_pinned(&self) -> bool {
        self.window_pinned
    }

    pub fn is_blur_exempt(&self, window: &mut Window, cx: &mut App) -> bool {
        if self.is_on_settings() || self.window_pinned || self.runtime.has_active_modal_dialog() {
            return true;
        }
        self.history
            .update(cx, |h, cx| h.is_blur_exempt(window, cx))
    }

    /// Dismisses transient history overlays (context menu / group dropdown) on outside clicks or blur.
    pub fn dismiss_transient_popovers(&mut self, cx: &mut Context<'_, Self>) -> bool {
        self.history
            .update(cx, |h, cx| h.dismiss_transient_popovers(cx))
    }

    /// Cancels any in-flight async geometry/morph/hover tasks and returns a fresh generation token.
    pub(super) fn cancel_pending_geometry(&mut self) -> u64 {
        self.geom_gen = self.geom_gen.wrapping_add(1);
        self.window_geom_task = None;
        self.hover_open_task = None;
        self.pending_stage_transition = false;
        self.locked_shell_rect = None;
        self.locked_shell_hide_content = false;
        self.shell_morph = None;
        self.geom_gen
    }

    pub fn is_morphing_or_locked(&self) -> bool {
        self.shell_morph.is_some()
            || self.locked_shell_rect.is_some()
            || self.pending_stage_transition
    }

    pub fn toggle_window_pin(&mut self, cx: &mut Context<'_, Self>) -> bool {
        self.window_pinned = !self.window_pinned;
        let pinned = self.window_pinned;
        if pinned {
            self.hover_expanded_panel = false;
        } else if !self.is_pointer_over {
            self.hover_left_at = Some(Instant::now());
        }
        self.history
            .update(cx, |h, cx| h.set_window_pinned(pinned, cx));
        cx.notify();
        pinned
    }

    pub(super) fn current_visual_height(&self, window: &Window) -> f32 {
        let raw_h =
            (f32::from(window.viewport_size().height) - window_shadow_margin() * 2.0).round();
        if raw_h >= AppConfig::WINDOW_HEIGHT_MIN * 0.5 {
            AppConfig::clamp_window_height(raw_h)
        } else {
            self.base_height_for_monitor(window.scale_factor())
        }
    }

    fn ensure_settings_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<SettingsView> {
        if let Some(existing) = &self.settings {
            return existing.clone();
        }
        let weak_close = cx.weak_entity();
        let settings_rt = Rc::clone(&self.runtime);
        let created = cx.new(|cx| {
            SettingsView::new(
                settings_rt,
                Rc::new(move |win, app| {
                    let _ = weak_close.update(app, |ws, cx| ws.exit_settings(win, cx));
                }),
                window,
                cx,
            )
        });
        self.settings = Some(created.clone());
        created
    }

    pub(super) fn prepare_settings_for_capsule_expand(
        &mut self,
        target_tab: Option<SettingsTab>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.was_slim_before_settings = self.history.read(cx).is_slim();
        self.pre_settings_origin = None;
        self.settings_settled_origin = None;
        let rendered_palette = self.rendered_palette.clone();
        let settings_view = self.ensure_settings_view(window, cx);
        settings_view.update(cx, |s, cx| {
            if let Some(tab) = target_tab {
                s.select_tab(tab, cx);
            } else {
                s.refresh_active_tab_metrics();
            }
            s.set_animated_palette(rendered_palette, cx);
        });
        self.page = ActivePage::Settings;
    }

    pub fn open_settings(
        &mut self,
        target_tab: Option<SettingsTab>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.page == ActivePage::Settings {
            if let Some(tab) = target_tab
                && let Some(settings_view) = &self.settings
            {
                settings_view.update(cx, |s, cx| s.select_tab(tab, cx));
            }
            return;
        }
        self.commit_user_resize_if_armed(window, cx);
        let slim_now = self.history.read(cx).is_slim();
        self.was_slim_before_settings = slim_now;
        let geom_token = self.cancel_pending_geometry();
        self.is_focused = true;
        self.stage = FloatingStage::FullPanel;

        let cur_h = self.current_visual_height(window);
        let cur_visual_w = f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0;
        let rendered_palette = self.rendered_palette.clone();
        let settings_view = self.ensure_settings_view(window, cx);
        settings_view.update(cx, |s, cx| {
            if let Some(tab) = target_tab {
                s.select_tab(tab, cx);
            } else {
                s.refresh_active_tab_metrics();
            }
            s.set_animated_palette(rendered_palette, cx);
            s.focus_self(window, cx);
        });

        let dual_w = self.dual_width();
        let slim_w = self.slim_width();
        if slim_now || cur_visual_w < dual_w {
            let scale = window.scale_factor().max(0.5);
            let win_handle = window.window_handle();
            let (origin, phys_start_w, phys_start_h, start_w) =
                Self::current_physical_visual_metrics(window, slim_w, cur_h, scale);
            self.pre_settings_origin = origin;
            self.settings_settled_origin = None;
            let phys_w = (dual_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
            let work_area = own_window_monitor_work_area();
            let predicted = origin
                .map(|orig| {
                    compute_drawer_expand_origin(
                        orig,
                        phys_start_w,
                        phys_w,
                        phys_start_h,
                        work_area,
                        phys_margin,
                    )
                })
                .or_else(|| predict_clamped_visual_origin(phys_w, phys_h, origin, phys_margin));
            let (raw_from_x, origin_shifted) = match (origin, predicted) {
                (Some((px_x, px_y)), Some((sx, sy))) => (
                    (px_x - sx) as f32 / scale,
                    (px_x - sx).abs() > 1 || (px_y - sy).abs() > 1,
                ),
                _ => (0.0, false),
            };
            let max_local_x = (dual_w - start_w).max(0.0);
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
                    origin.map(|(px_x, px_y)| {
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
                        ws.page = ActivePage::Settings;
                        ws.settings_settled_origin = predicted;
                        ws.shell_morph = Some(ShellMorphAnim {
                            from_x,
                            from_y,
                            from_w: start_w.min(dual_w),
                            from_h: cur_h,
                            from_r: LayoutSpec::WINDOW_RADIUS,
                            to_x: 0.0,
                            to_y: 0.0,
                            to_w: dual_w,
                            to_h: cur_h,
                            to_r: LayoutSpec::WINDOW_RADIUS,
                            inner_w: dual_w,
                            inner_h: cur_h,
                            fade_content: true,
                            fluid_drawer: None,
                            hold_at_start,
                            glide_window: None,
                            completion: MorphCompletion::None,
                            spring: Some(SpringState::new(0.0, 1.0, SpringConfig::drawer())),
                            last_step_at: Instant::now(),
                            started_at: Instant::now(),
                            duration_ms: MotionSpec::DRAWER_EXPAND_MS,
                        });
                        post_resize_baseline = ws.render_count;
                        cx.notify();
                    });
                    window.refresh();
                });

                sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                let placed = if let Some((sx, sy)) = predicted {
                    apply_own_window_visual_bounds(sx, sy, phys_w, phys_h, None)
                } else {
                    resize_own_window_clamped(phys_w, phys_h, origin, phys_margin).is_some()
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
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            self.page = ActivePage::Settings;
            self.start_page_transition(true, cx);
            cx.notify();
        }
    }

    pub fn exit_settings(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.page == ActivePage::History {
            return;
        }
        self.commit_user_resize_if_armed(window, cx);
        self.page = ActivePage::History;
        self.is_focused = true;
        self.stage = FloatingStage::FullPanel;

        let cur_h = self.current_visual_height(window);
        let slim_restore = self.history.read(cx).is_slim();
        let need_refresh = self.history_snapshot_dirty;
        self.history_snapshot_dirty = false;
        let palette = self.rendered_palette.clone();
        self.history.update(cx, |h, cx| {
            h.set_animated_palette(palette, cx);
            if need_refresh {
                h.refresh_items(cx);
            }
            h.focus_search(window, cx);
        });

        if self.was_slim_before_settings || slim_restore {
            let dual_w = self.dual_width();
            let slim_w = self.slim_width();
            let scale = window.scale_factor().max(0.5);
            let (cur_origin, phys_dual_w, phys_cur_h, start_dual_w) =
                Self::current_physical_visual_metrics(window, dual_w, cur_h, scale);
            let phys_slim_w = (slim_w * scale).round() as i32;
            let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
            let work_area = own_window_monitor_work_area();
            let (target_origin, to_x, to_y) = if let Some(origin) = cur_origin {
                let (tx, ty, lx, ly) = compute_slim_collapse_target(
                    origin,
                    self.settings_settled_origin,
                    self.pre_settings_origin,
                    work_area,
                    (phys_dual_w, phys_slim_w, phys_cur_h, phys_margin),
                    scale,
                );
                (Some((tx, ty)), lx, ly)
            } else {
                (None, 0.0, 0.0)
            };
            self.was_slim_before_settings = false;
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;

            self.shell_morph = Some(ShellMorphAnim {
                from_x: 0.0,
                from_y: 0.0,
                from_w: start_dual_w,
                from_h: cur_h,
                from_r: LayoutSpec::WINDOW_RADIUS,
                to_x,
                to_y,
                to_w: slim_w,
                to_h: cur_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: slim_w,
                inner_h: cur_h,
                fade_content: false,
                fluid_drawer: None,
                hold_at_start: false,
                glide_window: None,
                completion: MorphCompletion::ShrinkToPanel {
                    target_origin,
                    target_width: slim_w,
                    target_height: cur_h,
                    apply_slim: None,
                },
                spring: Some(SpringState::new(0.0, 1.0, SpringConfig::drawer())),
                last_step_at: Instant::now(),
                started_at: Instant::now(),
                duration_ms: MotionSpec::DRAWER_COLLAPSE_MS,
            });
            self.schedule_animation_frame(window, cx);
            cx.notify();
        } else {
            self.was_slim_before_settings = false;
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            self.start_page_transition(false, cx);
            cx.notify();
        }
    }

    /// Returns `true` when resting peacefully in mini-capsule standby with no active animations.
    pub fn is_quiet_capsule_idle(&self) -> bool {
        self.stage == FloatingStage::MiniCapsuleIdle
            && !self.is_pointer_over
            && self.shell_morph.is_none()
            && self.capsule_hover_pop_start.is_none()
            && self.capsule_scale_spring.is_none()
            && self.capsule_pulse_start.is_none()
            && self.page_transition.is_none()
    }

    pub fn release_full_preview_image(&mut self, cx: &mut Context<'_, Self>) -> Option<Arc<Image>> {
        self.history
            .update(cx, |h, _cx| h.release_full_preview_image())
    }

    pub fn reclaim_light_idle_caches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<Arc<Image>> {
        if self.page == ActivePage::History {
            self.settings = None;
        }
        self.history
            .update(cx, |h, cx| h.reclaim_light_idle_caches(window, cx))
    }

    pub fn reclaim_deep_idle_caches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<Arc<Image>> {
        if self.page == ActivePage::History {
            self.settings = None;
        }
        self.history
            .update(cx, |h, cx| h.reclaim_deep_idle_caches(window, cx))
    }

    pub fn tick_capsule_hover(
        &mut self,
        now: Instant,
        effective_over: Option<bool>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if is_blind_dragging() {
            return false;
        }
        let mut left_window = false;
        if let Some(over) = effective_over
            && self.is_pointer_over != over
        {
            self.is_pointer_over = over;
            if over {
                if !self.suppress_hover_until_leave {
                    self.hover_entered_at = Some(now);
                    self.hover_left_at = None;
                    if self.stage == FloatingStage::MiniCapsuleIdle
                        && !self.pending_stage_transition
                    {
                        self.capsule_hover_pop_start = Some(now);
                        self.capsule_scale_spring = None;
                        self.schedule_animation_frame(window, cx);
                    } else if self.stage == FloatingStage::FullPanel
                        && self.capsule_expand_trigger == CapsuleExpandTrigger::Hover
                        && self.shell_morph.is_some_and(|m| m.is_closing_to_idle())
                    {
                        self.restore_full_panel(true, true, window, cx);
                    }
                }
            } else {
                left_window = true;
                self.suppress_hover_until_leave = false;
                self.hover_left_at = Some(now);
                self.hover_entered_at = None;
                if self.stage == FloatingStage::MiniCapsuleIdle {
                    self.capsule_hover_pop_start = None;
                }
            }
            cx.notify();
        }

        if self.pending_stage_transition {
            return left_window;
        }

        match self.stage {
            FloatingStage::MiniCapsuleIdle => {
                if self.capsule_expand_trigger == CapsuleExpandTrigger::Hover
                    && self.is_pointer_over
                    && !self.suppress_hover_until_leave
                    && let Some(entered) = self.hover_entered_at
                    && now.duration_since(entered)
                        >= Duration::from_millis(MotionSpec::CAPSULE_HOVER_OPEN_MS)
                {
                    self.restore_full_panel(true, true, window, cx);
                }
            }
            FloatingStage::FullPanel => {
                let already_closing = self.shell_morph.is_some_and(|m| m.is_closing_to_idle());
                let editing = self.history.read(cx).is_editing_inline();
                if self.hover_expanded_panel
                    && !self.window_pinned
                    && !self.is_focused
                    && !self.is_on_settings()
                    && !editing
                    && !already_closing
                    && !self.is_pointer_over
                    && let Some(left) = self.hover_left_at
                    && now.duration_since(left) >= Duration::from_millis(CAPSULE_LEAVE_COLLAPSE_MS)
                {
                    self.enter_mini_capsule_idle(window, cx);
                }
            }
        }
        left_window
    }

    pub fn refresh_events(
        &mut self,
        history_changed: bool,
        config_changed: bool,
        update_changed: bool,
        toast_changed: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if config_changed {
            let cfg = self.runtime.snapshot_config();
            self.capsule_expand_trigger = cfg.capsule_expand_trigger;
            self.sync_theme_transition(window, cx);
            let next_scale_pct = cfg.normalized_ui_scale_percent();
            if next_scale_pct != self.active_ui_scale_percent {
                self.active_ui_scale_percent = next_scale_pct;
                if self.stage == FloatingStage::FullPanel {
                    let target_w =
                        if self.page == ActivePage::Settings || !self.history.read(cx).is_slim() {
                            self.dual_width()
                        } else {
                            self.slim_width()
                        };
                    let target_h = self.base_height_for_monitor(window.scale_factor());
                    self.schedule_clamped_resize(target_w, target_h, None, false, window, cx);
                }
            }
            self.history.update(cx, |view, cx| {
                view.refresh_locale_placeholders(window, cx);
                view.refresh_items(cx);
            });
            if let Some(settings) = &self.settings {
                settings.update(cx, |view, cx| {
                    view.refresh_locale_placeholders(window, cx);
                });
            }
        }

        if toast_changed {
            self.history.update(cx, |view, cx| {
                view.sync_pending_toast(cx);
            });
        }

        if history_changed {
            if self.stage == FloatingStage::MiniCapsuleIdle {
                self.history_snapshot_dirty = true;
                self.capsule_pulse_start = Some(Instant::now());
                self.schedule_animation_frame(window, cx);
            } else if self.page == ActivePage::Settings {
                self.history_snapshot_dirty = true;
                if let Some(settings) = &self.settings {
                    settings.update(cx, |view, cx| {
                        view.refresh_active_tab_metrics();
                        cx.notify();
                    });
                }
                // Ensure locked vault editors clear sensitive buffers even when locked from Settings.
                let cfg = self.runtime.snapshot_config();
                if !self
                    .runtime
                    .vault
                    .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
                {
                    self.history.update(cx, |view, cx| {
                        view.clear_vault_editor_if_locked(window, cx);
                    });
                }
            } else {
                self.history_snapshot_dirty = false;
                self.history.update(cx, |view, cx| {
                    view.refresh_items(cx);
                });
            }
        } else if update_changed {
            self.history.update(cx, |_, cx| cx.notify());
            if let Some(settings) = &self.settings {
                settings.update(cx, |_, cx| cx.notify());
            }
        } else if self.page == ActivePage::Settings
            && let Some(settings) = &self.settings
        {
            settings.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }
}

impl Render for AppWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.render_count = self.render_count.wrapping_add(1);
        let now = Instant::now();
        if !self.has_active_animations() {
            let cfg = self.runtime.snapshot_config();
            let resolved = ThemeSignature::from_config(&cfg, window.appearance());
            if resolved != self.active_theme_sig && self.theme_transition.is_none() {
                self.sync_theme_transition(window, cx);
            }
        }

        self.schedule_animation_frame(window, cx);

        let palette = self.rendered_palette.clone();
        let is_capsule_mode = self.stage == FloatingStage::MiniCapsuleIdle;

        if !is_capsule_mode
            && !self.is_morphing_or_locked()
            && USER_RESIZE_ARMED.load(Ordering::Acquire)
        {
            let observed_h =
                (f32::from(window.viewport_size().height) - window_shadow_margin() * 2.0).round();
            if observed_h >= AppConfig::WINDOW_HEIGHT_MIN {
                let clamped_h = AppConfig::clamp_window_height(observed_h);
                if (clamped_h - self.base_height()).abs() >= 1.0
                    && (clamped_h - self.last_observed_visual_height).abs() >= 1.0
                {
                    self.last_observed_visual_height = clamped_h;
                    self.pending_height_persist = Some(clamped_h);
                }
            }

            let cur_is_slim = self.page == ActivePage::History && self.history.read(cx).is_slim();
            let observed_w =
                (f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0).round();
            let (configured_w, clamped_w) = if cur_is_slim {
                (self.slim_width(), AppConfig::clamp_slim_width(observed_w))
            } else {
                (self.dual_width(), AppConfig::clamp_dual_width(observed_w))
            };
            if observed_w >= 80.0
                && (clamped_w - configured_w).abs() >= 1.0
                && (cur_is_slim != self.last_observed_width_is_slim
                    || (clamped_w - self.last_observed_visual_width).abs() >= 1.0)
            {
                self.last_observed_width_is_slim = cur_is_slim;
                self.last_observed_visual_width = clamped_w;
                self.pending_width_persist = Some((cur_is_slim, clamped_w));
            }
        }

        let morph_sample = self.shell_morph.map(|m| (m, m.sample(now)));
        let locked_rect = self.locked_shell_rect;

        let capsule_scale = if self.stage == FloatingStage::MiniCapsuleIdle {
            if let Some(pop_start) = self.capsule_hover_pop_start {
                let t = (now.saturating_duration_since(pop_start).as_secs_f32() * 1000.0
                    / MotionSpec::CAPSULE_HOVER_SPRING_MS)
                    .clamp(0.0, 1.0);
                1.0 + (MotionSpec::CAPSULE_HOVER_ICON_SCALE - 1.0) * spring_overshoot(t)
            } else if let Some((mut spring, last_at)) = self.capsule_scale_spring {
                let dt = now.saturating_duration_since(last_at).as_secs_f32();
                spring.step(dt).clamp(0.88, 1.12)
            } else {
                1.0
            }
        } else {
            1.0
        };

        let morph_content_opacity = match morph_sample {
            Some((m, (_, _, _, _, _, p, _))) if m.fade_content => {
                if m.is_closing_to_idle() {
                    (1.0 - p * 1.35).clamp(0.0, 1.0)
                } else {
                    (0.22 + p * 0.78).clamp(0.0, 1.0)
                }
            }
            _ => 1.0,
        };

        let capsule_pulse_strength = if self.stage == FloatingStage::MiniCapsuleIdle {
            self.capsule_pulse_start.map_or(0.0, |start| {
                let t = (now.saturating_duration_since(start).as_secs_f32() * 1000.0
                    / CAPSULE_PULSE_MS)
                    .clamp(0.0, 1.0);
                if t < 0.25 {
                    t / 0.25
                } else {
                    1.0 - (t - 0.25) / 0.75
                }
            })
        } else {
            0.0
        };

        let body: AnyElement = match self.stage {
            FloatingStage::MiniCapsuleIdle => {
                let act = Rc::clone(&self.on_action);
                render_idle_mini_capsule(
                    self.capsule_placement.is_horizontal(),
                    capsule_scale,
                    1.0,
                    capsule_pulse_strength,
                    &palette,
                    Rc::new(move || act(ShellAction::CapsuleExpandFull)),
                )
            }
            FloatingStage::FullPanel => {
                let base_content = match self.page {
                    ActivePage::History => self.history.clone().into_any_element(),
                    ActivePage::Settings => self.settings.clone().map_or_else(
                        || self.history.clone().into_any_element(),
                        |s| s.into_any_element(),
                    ),
                };
                let content_with_morph = if let Some((m, _)) = morph_sample {
                    if m.fluid_drawer.is_some() {
                        div()
                            .size_full()
                            .opacity(morph_content_opacity)
                            .child(base_content)
                            .into_any_element()
                    } else {
                        div()
                            .w(px(m.inner_w))
                            .h(px(m.inner_h))
                            .flex_shrink_0()
                            .opacity(morph_content_opacity)
                            .child(base_content)
                            .into_any_element()
                    }
                } else if self.locked_shell_hide_content {
                    div()
                        .size_full()
                        .opacity(0.0)
                        .child(base_content)
                        .into_any_element()
                } else {
                    base_content
                };
                if let Some(tr) = self.page_transition {
                    let p = tr.eased_progress(now);
                    let offset_x = if tr.to_settings {
                        lerp_f32(MotionSpec::SETTINGS_ENTER_SLIDE_X, 0.0, p)
                    } else {
                        lerp_f32(MotionSpec::SETTINGS_EXIT_SLIDE_X, 0.0, p)
                    };
                    div()
                        .relative()
                        .left(px(offset_x))
                        .size_full()
                        .opacity(p)
                        .child(content_with_morph)
                        .into_any_element()
                } else {
                    content_with_morph
                }
            }
        };

        let shell_radius = if let Some((_, (_, _, _, _, r, _, _))) = morph_sample {
            r
        } else {
            match self.stage {
                FloatingStage::MiniCapsuleIdle => 999.0,
                FloatingStage::FullPanel => LayoutSpec::WINDOW_RADIUS,
            }
        };

        let capsule_glass = if is_capsule_mode {
            Some(capsule_liquid_glass_style(
                palette.is_dark,
                self.is_pointer_over,
                is_blind_dragging(),
                capsule_pulse_strength,
            ))
        } else {
            None
        };

        let shell_shadows = capsule_glass
            .as_ref()
            .map_or_else(|| palette.window_shadows(), |glass| glass.shadows.clone());

        let mut shell_el = div()
            .id("clipboardx-window-shell")
            .font_family(crate::theme::ui_font_family())
            .rounded(px(shell_radius))
            .bg(if let Some(glass) = capsule_glass {
                glass.bg
            } else {
                palette.bg_window.into()
            })
            .shadow(shell_shadows)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, window, _| {
                    this.hover_open_task = None;
                    this.drag_velocity.reset();
                    if let Some(pos) = cursor_screen_pos() {
                        this.drag_velocity.record(pos, Instant::now());
                    }
                    this.drag.on_mouse_down(ev.position, window.scale_factor());
                    (this.on_action)(ShellAction::WakeStandby);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev, window, cx| {
                if this.drag.on_mouse_move(ev, window, cx) {
                    if let Some(pos) = cursor_screen_pos() {
                        this.drag_velocity.record(pos, Instant::now());
                    }
                    if this.shell_morph.is_some() || this.hover_open_task.is_some() {
                        let _ = this.cancel_pending_geometry();
                        this.history
                            .update(cx, |h, cx| h.set_drawer_transition(None, cx));
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.finish_blind_drag(window, cx);
                }),
            )
            .child(
                div()
                    .size_full()
                    .rounded(px(shell_radius))
                    .overflow_hidden()
                    .child(body),
            )
            .when(
                !is_capsule_mode && locked_rect.is_none() && morph_sample.is_none(),
                |el| el.children(window_resize_handles()),
            );

        shell_el = shell_el.on_hover(cx.listener(|this, hovered: &bool, window, cx| {
            let now = Instant::now();
            if *hovered {
                if this.stage == FloatingStage::MiniCapsuleIdle {
                    this.runtime.remember_foreground_window();
                    (this.on_action)(ShellAction::WakeStandby);
                    this.is_pointer_over = true;
                    if !this.suppress_hover_until_leave
                        && !this.pending_stage_transition
                        && !is_blind_dragging()
                    {
                        this.hover_entered_at = Some(now);
                        this.hover_left_at = None;
                        this.capsule_hover_pop_start = Some(now);
                        this.capsule_scale_spring = None;
                        this.schedule_animation_frame(window, cx);
                        if this.capsule_expand_trigger == CapsuleExpandTrigger::Hover {
                            let geom_token = this.geom_gen;
                            let win_handle = window.window_handle();
                            this.hover_open_task = Some(cx.spawn(async move |weak, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(MotionSpec::CAPSULE_HOVER_OPEN_MS))
                                    .await;
                                let _ = win_handle.update(cx, |_, window, cx| {
                                    let _ = weak.update(cx, |ws, cx| {
                                        if ws.geom_gen == geom_token
                                            && ws.stage == FloatingStage::MiniCapsuleIdle
                                            && ws.is_pointer_over
                                            && !ws.suppress_hover_until_leave
                                            && !ws.pending_stage_transition
                                            && !is_blind_dragging()
                                            && ws.capsule_expand_trigger
                                                == CapsuleExpandTrigger::Hover
                                        {
                                            ws.restore_full_panel(true, true, window, cx);
                                        }
                                    });
                                });
                            }));
                        }
                        cx.notify();
                    }
                } else if !this.is_pointer_over {
                    this.is_pointer_over = true;
                    this.hover_entered_at = Some(now);
                    this.hover_left_at = None;
                    cx.notify();
                }
            } else if this.stage == FloatingStage::MiniCapsuleIdle {
                this.hover_open_task = None;
                this.is_pointer_over = false;
                this.suppress_hover_until_leave = false;
                this.hover_left_at = Some(now);
                this.hover_entered_at = None;
                this.capsule_hover_pop_start = None;
                if let Some((ref mut spring, _)) = this.capsule_scale_spring {
                    spring.retarget(1.0);
                }
                cx.notify();
            } else if is_cursor_over_own_window().is_none() && this.is_pointer_over {
                this.is_pointer_over = false;
                this.suppress_hover_until_leave = false;
                this.hover_left_at = Some(now);
                this.hover_entered_at = None;
                cx.notify();
            }
        }));

        let scale = window.scale_factor().max(0.5);
        if let Some((lx, ly, lw, lh)) = locked_rect {
            shell_el = shell_el
                .absolute()
                .left(px(snap_to_physical_px(window_shadow_margin() + lx, scale)))
                .top(px(snap_to_physical_px(window_shadow_margin() + ly, scale)))
                .w(px(snap_to_physical_px(lw, scale)))
                .h(px(snap_to_physical_px(lh, scale)));
        } else if let Some((_, (mx, my, mw, mh, _, _, _))) = morph_sample {
            shell_el = shell_el
                .absolute()
                .left(px(snap_to_physical_px(window_shadow_margin() + mx, scale)))
                .top(px(snap_to_physical_px(window_shadow_margin() + my, scale)))
                .w(px(snap_to_physical_px(mw, scale)))
                .h(px(snap_to_physical_px(mh, scale)));
        } else {
            shell_el = shell_el.relative().size_full();
        }

        div()
            .id("clipboardx-shadow-host")
            .relative()
            .size_full()
            .p(px(window_shadow_margin()))
            .bg(gpui_kit::transparent_black())
            .on_mouse_move(cx.listener(|this, ev, window, cx| {
                if this.drag.on_mouse_move(ev, window, cx) {
                    if let Some(pos) = cursor_screen_pos() {
                        this.drag_velocity.record(pos, Instant::now());
                    }
                    if this.shell_morph.is_some() || this.hover_open_task.is_some() {
                        let _ = this.cancel_pending_geometry();
                        this.history
                            .update(cx, |h, cx| h.set_drawer_transition(None, cx));
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.finish_blind_drag(window, cx);
                }),
            )
            .child(shell_el)
    }
}

fn window_resize_handles() -> Vec<AnyElement> {
    const EDGE: f32 = 4.0;
    const CORNER: f32 = 10.0;

    vec![
        resize_handle(
            "resize-n",
            WindowResizeEdge::Top,
            ResizeEdge::Top,
            CursorStyle::ResizeUpDown,
            |d| d.top_0().left(px(CORNER)).right(px(CORNER)).h(px(EDGE)),
        ),
        resize_handle(
            "resize-s",
            WindowResizeEdge::Bottom,
            ResizeEdge::Bottom,
            CursorStyle::ResizeUpDown,
            |d| d.bottom_0().left(px(CORNER)).right(px(CORNER)).h(px(EDGE)),
        ),
        resize_handle(
            "resize-w",
            WindowResizeEdge::Left,
            ResizeEdge::Left,
            CursorStyle::ResizeLeftRight,
            |d| d.left_0().top(px(CORNER)).bottom(px(CORNER)).w(px(EDGE)),
        ),
        resize_handle(
            "resize-e",
            WindowResizeEdge::Right,
            ResizeEdge::Right,
            CursorStyle::ResizeLeftRight,
            |d| d.right_0().top(px(CORNER)).bottom(px(CORNER)).w(px(EDGE)),
        ),
        resize_handle(
            "resize-nw",
            WindowResizeEdge::TopLeft,
            ResizeEdge::TopLeft,
            CursorStyle::ResizeUpLeftDownRight,
            |d| d.top_0().left_0().size(px(CORNER)),
        ),
        resize_handle(
            "resize-ne",
            WindowResizeEdge::TopRight,
            ResizeEdge::TopRight,
            CursorStyle::ResizeUpRightDownLeft,
            |d| d.top_0().right_0().size(px(CORNER)),
        ),
        resize_handle(
            "resize-sw",
            WindowResizeEdge::BottomLeft,
            ResizeEdge::BottomLeft,
            CursorStyle::ResizeUpRightDownLeft,
            |d| d.bottom_0().left_0().size(px(CORNER)),
        ),
        resize_handle(
            "resize-se",
            WindowResizeEdge::BottomRight,
            ResizeEdge::BottomRight,
            CursorStyle::ResizeUpLeftDownRight,
            |d| d.bottom_0().right_0().size(px(CORNER)),
        ),
    ]
}

fn resize_handle(
    id: &'static str,
    native_edge: WindowResizeEdge,
    gpui_edge: ResizeEdge,
    cursor: CursorStyle,
    position: impl FnOnce(gpui_kit::Stateful<gpui_kit::Div>) -> gpui_kit::Stateful<gpui_kit::Div>,
) -> AnyElement {
    position(div().id(id).absolute().cursor(cursor))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            reset_blind_drag_click_guard();
            USER_RESIZE_ARMED.store(true, Ordering::Release);
            cx.stop_propagation();
            policy::start_borderless_window_resize(native_edge, gpui_edge, window);
        })
        .into_any_element()
}

impl AppWorkspaceView {
    /// Reads the final resting viewport dimensions after a user border-resize drag completes,
    /// commits modified width (for the current slim/dual mode) and height to `AppRuntime`, and
    /// disarms `USER_RESIZE_ARMED`.
    pub fn commit_user_resize_if_armed(&mut self, window: &Window, cx: &App) {
        if !USER_RESIZE_ARMED.swap(false, Ordering::AcqRel) {
            if let Some(h) = self.pending_height_persist.take() {
                self.runtime.persist_window_height(Some(h));
            }
            if let Some((is_slim, w)) = self.pending_width_persist.take() {
                self.runtime.persist_window_width(is_slim, Some(w));
            }
            return;
        }
        if self.stage == FloatingStage::MiniCapsuleIdle || self.is_morphing_or_locked() {
            self.pending_height_persist = None;
            self.pending_width_persist = None;
            return;
        }

        let observed_h =
            (f32::from(window.viewport_size().height) - window_shadow_margin() * 2.0).round();
        let pending_h = self.pending_height_persist.take();
        if observed_h >= AppConfig::WINDOW_HEIGHT_MIN {
            let clamped_h = AppConfig::clamp_window_height(observed_h);
            let h_changed = (clamped_h - self.base_height()).abs() >= 1.0 || pending_h.is_some();
            self.last_observed_visual_height = clamped_h;
            if h_changed {
                self.runtime.persist_window_height(Some(clamped_h));
            }
        } else if let Some(h) = pending_h {
            self.runtime.persist_window_height(Some(h));
        }

        let cur_is_slim = self.page == ActivePage::History && self.history.read(cx).is_slim();
        let observed_w =
            (f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0).round();
        let pending_w = self.pending_width_persist.take();
        let (configured_w, clamped_w) = if cur_is_slim {
            (self.slim_width(), AppConfig::clamp_slim_width(observed_w))
        } else {
            (self.dual_width(), AppConfig::clamp_dual_width(observed_w))
        };
        if observed_w >= 80.0 {
            let w_changed = (clamped_w - configured_w).abs() >= 1.0 || pending_w.is_some();
            self.last_observed_width_is_slim = cur_is_slim;
            self.last_observed_visual_width = clamped_w;
            if w_changed {
                self.runtime
                    .persist_window_width(cur_is_slim, Some(clamped_w));
                self.pre_expand_origin = None;
                self.expanded_settled_origin = None;
                self.pre_settings_origin = None;
                self.settings_settled_origin = None;
            }
        } else if let Some((is_slim, w)) = pending_w {
            self.runtime.persist_window_width(is_slim, Some(w));
        }
    }

    /// Reads live physical visual `(origin, width, height)` directly from OS window geometry when
    /// available, falling back cleanly to logical `window.viewport_size()`.
    pub(super) fn current_physical_visual_metrics(
        window: &Window,
        fallback_w: f32,
        fallback_h: f32,
        scale: f32,
    ) -> (Option<(i32, i32)>, i32, i32, f32) {
        if let Some((l, t, r, b)) = own_window_visual_rect() {
            let phys_w = (r - l).max(24);
            let phys_h = (b - t).max(24);
            let logical_w = phys_w as f32 / scale.max(0.5);
            return (Some((l, t)), phys_w, phys_h, logical_w);
        }
        let actual_w =
            (f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0).round();
        let logical_w = if actual_w >= 80.0 {
            actual_w
        } else {
            fallback_w
        };
        let phys_w = (logical_w * scale).round() as i32;
        let phys_h = (fallback_h * scale).round() as i32;
        (own_window_visual_origin(), phys_w, phys_h, logical_w)
    }

    pub fn finish_blind_drag(&mut self, window: &Window, cx: &mut Context<'_, Self>) -> bool {
        let now = Instant::now();
        let release_velocity = self.drag_velocity.velocity_px_per_sec(now);
        self.drag_velocity.reset();
        let was_dragging = self.drag.on_mouse_up();
        if was_dragging {
            self.hover_entered_at = None;
            self.hover_left_at = None;
            let scale = window.scale_factor().max(0.5);
            let auto_snap = self.runtime.snapshot_config().auto_edge_snap;
            let snap_phys = if auto_snap {
                (CAPSULE_SNAP_THRESHOLD_LOGICAL * scale).round() as i32
            } else {
                0
            };
            if self.stage == FloatingStage::MiniCapsuleIdle {
                let phys_margin = (CAPSULE_DOCK_MARGIN_LOGICAL * scale).round() as i32;
                if let (Some(cur_rect), Some(work)) =
                    (own_window_visual_rect(), own_window_monitor_work_area())
                {
                    let outcome = compute_capsule_snap_after_drag_with_velocity(
                        ScreenRect::from_tuple(cur_rect),
                        ScreenRect::from_tuple(work),
                        phys_margin,
                        snap_phys,
                        scale,
                        release_velocity,
                    );
                    let moved_to_snap = cur_rect.0 != outcome.vis_x || cur_rect.1 != outcome.vis_y;
                    let size_changed = (cur_rect.2 - cur_rect.0) != outcome.phys_w
                        || (cur_rect.3 - cur_rect.1) != outcome.phys_h;
                    let geom_token = self.geom_gen;
                    let target_x = outcome.vis_x;
                    let target_y = outcome.vis_y;
                    let target_w = outcome.phys_w;
                    let target_h = outcome.phys_h;
                    cx.spawn(async move |this, cx| {
                        let still_valid = this
                            .read_with(cx, |ws, _| ws.geom_gen == geom_token)
                            .unwrap_or(false);
                        if !still_valid {
                            return;
                        }
                        if size_changed {
                            sync_native_shadow_region_scaled(scale, CAPSULE_IDLE_RADIUS);
                            let _ = apply_own_window_visual_bounds(
                                target_x, target_y, target_w, target_h, None,
                            );
                        } else {
                            let _ = move_own_window_visual_to(target_x, target_y);
                        }
                    })
                    .detach();
                    self.free_capsule_panel_offset = None;
                    self.capsule_placement = outcome.placement;
                    if moved_to_snap || size_changed {
                        self.capsule_scale_spring = Some((
                            SpringState::with_velocity(
                                1.0,
                                1.0,
                                -2.2,
                                SpringConfig::capsule_bounce(),
                            ),
                            now,
                        ));
                        self.schedule_animation_frame(window, cx);
                    }
                }
            } else if let Some((pl, pt, pr, pb)) = own_window_visual_rect() {
                self.runtime.persist_window_origin((pl, pt));
                let (next_placement, next_offset) = update_placement_after_panel_drag(
                    ScreenRect::from_tuple((pl, pt, pr, pb)),
                    own_window_monitor_work_area().map(ScreenRect::from_tuple),
                    self.capsule_placement,
                    self.free_capsule_panel_offset,
                    scale,
                    snap_phys,
                );
                self.capsule_placement = next_placement;
                self.free_capsule_panel_offset = next_offset;
            }
        }
        was_dragging
    }
}
