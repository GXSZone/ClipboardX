//! Zero-reflow atomic freeze-curtain morph transitions between the dual-form frosted capsule,
//! the floating history panel, and the inline Settings center.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cbx_model::{AppConfig, CapsuleExpandTrigger, LayoutSpec, SettingsTab, WindowPopupPosition};
use cbx_shell_fsm::{
    CapsulePlacement, DOCK_MARGIN_LOGICAL, PopupPositionInput, ScreenRect,
    compute_capsule_collapse_plan, compute_panel_bounds_from_capsule, compute_popup_visual_origin,
    compute_slim_collapse_target,
};
use cbx_ui_primitives::{MotionSpec, SpringConfig, SpringState, is_blind_dragging};
use gpui_kit::{Context, Window};

use crate::platform_bridge::{global_platform_bundle, window_shadow_margin};
use crate::shell::capsule::{
    CAPSULE_FREE_HEIGHT, CAPSULE_FREE_WIDTH, CapsuleVisualForm, capsule_native_physical_size,
    compute_capsule_visual_bounds_for_form, refine_collapse_target_for_dual_form,
};
use crate::shell::effect_executor::{
    bump_effect_gen, resize_visual_window, sync_native_shadow_region,
    sync_native_shadow_region_scaled,
};
use crate::shell::focus_controller::capture_caret_context;
use crate::shell::layout_transition::{AtomicDrawerExpandTarget, MorphCompletion, ShellMorphAnim};
use crate::shell::{
    ActivePage, AppWorkspaceView, CAPSULE_DOCK_MARGIN_LOGICAL, CAPSULE_IDLE_RADIUS,
    CAPSULE_OVERHANG_ALLOWANCE_LOGICAL, FloatingStage, SettingsOpenTarget,
};

impl AppWorkspaceView {
    /// Schedules a non-reentrant async native bounds update when the idle capsule switches
    /// between half-hidden (`22x58` / `58x22`), hover-peek (`40x58` / `58x40`), and free forms.
    pub(super) fn schedule_capsule_form_sync(
        &mut self,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.stage != FloatingStage::MiniCapsuleIdle || self.pending_stage_transition {
            return;
        }
        let form = self.active_capsule_form();
        let placement = self.capsule_placement;
        let scale = window.scale_factor().max(0.5);
        let win_handle = window.window_handle();
        let geom_token = self.geom_gen;
        let (guard_cell, form_token) = bump_effect_gen(&self.capsule_form_gen);
        let (logical_w, logical_h) = form.logical_size();
        let shadow_r = form.native_shadow_radius();

        cx.spawn(async move |this, cx| {
            let still_valid = this
                .read_with(cx, |ws, _| {
                    ws.geom_gen == geom_token
                        && ws.stage == FloatingStage::MiniCapsuleIdle
                        && !ws.pending_stage_transition
                })
                .unwrap_or(false);
            if !still_valid || guard_cell.get() != form_token {
                return;
            }
            let platform = global_platform_bundle();
            sync_native_shadow_region_scaled(scale, shadow_r);
            let placed = if let (Some(cur_rect), Some(work)) = (
                platform.window_frame.main_window_visual_rect(),
                platform.display.main_window_monitor_work_area(),
            ) {
                let (vx, vy, pw, ph) = compute_capsule_visual_bounds_for_form(
                    form,
                    placement,
                    ScreenRect::from_tuple(cur_rect),
                    ScreenRect::from_tuple(work),
                    scale,
                );
                platform
                    .window_frame
                    .apply_main_window_visual_bounds(vx, vy, pw, ph, None)
            } else {
                false
            };
            if placed {
                platform.window_frame.flush_main_window_paint();
            } else {
                let _ = win_handle.update(cx, |_, window, _| {
                    resize_visual_window(window, logical_w, logical_h);
                });
            }
        })
        .detach();
    }

    /// Updates hover dwell timers and drives edge-peek expansion, configurable pointer-leave
    /// collapse delays (`capsule_collapse_delay_ms`), and hover-triggered panel expansion.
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
                self.capsule_collapse_task = None;
                if !self.suppress_hover_until_leave {
                    self.hover_entered_at = Some(now);
                    self.hover_left_at = None;
                    if self.stage == FloatingStage::MiniCapsuleIdle
                        && !self.pending_stage_transition
                    {
                        if matches!(self.capsule_placement, CapsulePlacement::Docked { .. })
                            && !self.capsule_edge_peeked
                        {
                            self.capsule_edge_peeked = true;
                            self.schedule_capsule_form_sync(window, cx);
                        }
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

        let collapse_delay =
            Duration::from_millis(self.runtime.snapshot_config().capsule_collapse_delay_ms);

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
                } else if !self.is_pointer_over
                    && self.capsule_edge_peeked
                    && let Some(left) = self.hover_left_at
                    && now.duration_since(left) >= collapse_delay
                {
                    self.capsule_edge_peeked = false;
                    self.capsule_collapse_task = None;
                    self.schedule_capsule_form_sync(window, cx);
                    cx.notify();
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
                    && now.duration_since(left) >= collapse_delay
                {
                    self.enter_mini_capsule_idle(window, cx);
                }
            }
        }
        left_window
    }

    /// Smoothly morphs the active floating panel (`336x440` slim or `700x440` dual) directly
    /// into the resting dual-form capsule (`22x58` / `58x22` half-hidden on screen edges or
    /// `38x58` full oval when detached).
    pub fn enter_mini_capsule_idle(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.stage == FloatingStage::MiniCapsuleIdle {
            return;
        }
        if self.shell_morph.is_some_and(|m| m.is_closing_to_idle()) {
            return;
        }
        self.commit_user_resize_if_armed(window, cx);
        self.is_focused = false;
        self.hover_entered_at = None;
        self.hover_left_at = None;
        self.suppress_hover_until_leave = self.is_pointer_over;
        self.capsule_hover_pop_start = None;
        self.capsule_edge_peeked = false;
        self.capsule_drag_sized = false;
        self.capsule_near_snap_edge = false;
        self.capsule_collapse_task = None;
        let _ = bump_effect_gen(&self.capsule_form_gen);
        self.page_transition = None;
        let prev_morph = self.shell_morph;
        let _ = self.cancel_pending_geometry();
        self.history
            .update(cx, |h, cx| h.set_drawer_transition(None, cx));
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
        let actual_w =
            (f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0).round();
        let cur_w =
            if (AppConfig::SLIM_WIDTH_MIN..=AppConfig::DUAL_WIDTH_MAX + 4.0).contains(&actual_w) {
                actual_w
            } else {
                fallback_w
            };
        let from_rect = if let Some(m) = prev_morph {
            let (cx_loc, cy_loc, cw, ch, cr, _, _) = m.sample(now);
            (cx_loc, cy_loc, cw, ch, cr)
        } else {
            (0.0, 0.0, cur_w, cur_h, LayoutSpec::WINDOW_RADIUS)
        };

        let phys_cap_margin = (CAPSULE_DOCK_MARGIN_LOGICAL * scale).round() as i32;
        let phys_overhang = (CAPSULE_OVERHANG_ALLOWANCE_LOGICAL * scale).round() as i32;
        let resting_form = CapsuleVisualForm::resting_for_placement(self.capsule_placement);
        let (default_cap_w, default_cap_h) = resting_form.logical_size();
        let platform = &self.runtime.platform;

        let (target_vis_origin, to_x, to_y, cap_w, cap_h, glide_window) =
            if let (Some(panel_rect), Some(work)) = (
                platform.window_frame.main_window_visual_rect(),
                platform.display.main_window_monitor_work_area(),
            ) {
                let work_rect = ScreenRect::from_tuple(work);
                let plan = compute_capsule_collapse_plan(
                    ScreenRect::from_tuple(panel_rect),
                    work_rect,
                    self.capsule_placement,
                    phys_cap_margin,
                    phys_overhang,
                    scale,
                );
                self.capsule_placement = plan.updated_placement;
                let panel_end_origin = plan
                    .glide_window
                    .map_or((panel_rect.0, panel_rect.1), |(_, end)| end);
                let (refined_origin, rx, ry, rw, rh) = refine_collapse_target_for_dual_form(
                    plan.updated_placement,
                    work_rect,
                    panel_end_origin,
                    (plan.cap_x, plan.cap_y),
                    (plan.cap_logical_w, plan.cap_logical_h),
                    scale,
                );
                (Some(refined_origin), rx, ry, rw, rh, plan.glide_window)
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

        self.shell_morph = Some(
            ShellMorphAnim::new(
                from_rect,
                (to_x, to_y, cap_w, cap_h, CAPSULE_IDLE_RADIUS),
                (cur_w, cur_h),
                now,
                MotionSpec::CAPSULE_COLLAPSE_MS,
            )
            .with_fade(true)
            .with_glide(glide_window)
            .with_completion(MorphCompletion::ShrinkToCapsuleIdle {
                target_vis_origin,
                capsule_w: cap_w,
                capsule_h: cap_h,
            }),
        );
        self.schedule_animation_frame(window, cx);
        cx.notify();
    }

    /// Finalizes `MorphCompletion::ShrinkToCapsuleIdle` by shrinking the native window to the
    /// resting dual-form capsule footprint and triggering the landing settle spring bounce.
    pub(super) fn finish_shrink_to_capsule_idle(
        &mut self,
        morph: ShellMorphAnim,
        target_vis_origin: Option<(i32, i32)>,
        capsule_size: (f32, f32),
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (capsule_w, capsule_h) = capsule_size;
        self.geom_gen = self.geom_gen.wrapping_add(1);
        let geom_token = self.geom_gen;
        self.hover_open_task = None;
        self.capsule_collapse_task = None;
        self.hover_expanded_panel = false;
        self.is_focused = false;
        self.capsule_edge_peeked = false;
        self.capsule_drag_sized = false;
        self.capsule_near_snap_edge = false;
        self.locked_shell_rect = Some((morph.to_x, morph.to_y, morph.to_w, morph.to_h));
        self.locked_shell_hide_content = true;
        self.capsule_hover_pop_start = None;
        let scale = window.scale_factor().max(0.5);
        let win_handle = window.window_handle();
        let resting_form = CapsuleVisualForm::resting_for_placement(self.capsule_placement);
        let (phys_w, phys_h) = capsule_native_physical_size(resting_form, scale);
        let platform = Arc::clone(&self.runtime.platform);

        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
            let mut still_valid = false;
            let _ = win_handle.update(cx, |_, _, cx| {
                let _ = this.update(cx, |ws, _| {
                    if ws.geom_gen != geom_token {
                        return;
                    }
                    still_valid = true;
                    if ws.page == ActivePage::Settings {
                        ws.page = ActivePage::History;
                    }
                    ws.stage = FloatingStage::MiniCapsuleIdle;
                    ws.locked_shell_rect = None;
                    ws.locked_shell_hide_content = false;
                    ws.capsule_scale_spring = Some((
                        SpringState::with_velocity(1.0, 1.0, -2.5, SpringConfig::capsule_bounce()),
                        Instant::now(),
                    ));
                    if let Ok(mut sm) = ws.runtime.trigger_sm.lock() {
                        sm.mark_hidden();
                    }
                });
            });
            if !still_valid {
                return;
            }
            sync_native_shadow_region_scaled(scale, resting_form.native_shadow_radius());
            let placed = target_vis_origin.is_some_and(|(tx, ty)| {
                platform.window_frame.apply_main_window_visual_bounds(
                    tx,
                    ty,
                    phys_w,
                    phys_h,
                    Some(true),
                )
            });
            if placed {
                platform.window_frame.flush_main_window_paint();
            } else {
                let _ = win_handle.update(cx, |_, window, _| {
                    resize_visual_window(window, capsule_w, capsule_h);
                });
            }
            let cursor_still_on_capsule = platform
                .window_focus
                .is_cursor_over_main_window()
                .unwrap_or(false);
            let _ = win_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |ws, cx| {
                    if ws.geom_gen != geom_token {
                        return;
                    }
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

    /// Expands cleanly from the active capsule form directly into the full slim (`336x440`) or
    /// dual-pane (`700x440`) floating panel using pre-committed local `(from_x, from_y) -> (0, 0)`
    /// coordinates before resizing the OS window, eliminating first-frame flashing.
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
            self.hover_expanded_panel = false;
        }
        self.hover_entered_at = None;
        self.hover_left_at = None;
        self.capsule_hover_pop_start = None;
        self.capsule_scale_spring = None;
        self.capsule_collapse_task = None;

        if allow_expand
            && self.stage == FloatingStage::FullPanel
            && (self.shell_morph.is_some_and(|m| m.is_closing_to_idle())
                || self.locked_shell_rect.is_some())
        {
            self.suppress_hover_until_leave = false;
            let from_rect = if let Some(m) = self.shell_morph {
                let (x, y, w, h, r, _, _) = m.sample(now);
                (x, y, w, h, r)
            } else if let Some((lx, ly, lw, lh)) = self.locked_shell_rect {
                (lx, ly, lw, lh, CAPSULE_IDLE_RADIUS)
            } else {
                (
                    0.0,
                    0.0,
                    CAPSULE_FREE_WIDTH,
                    CAPSULE_FREE_HEIGHT,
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
            self.shell_morph = Some(
                ShellMorphAnim::new(
                    from_rect,
                    (0.0, 0.0, target_w, target_h, LayoutSpec::WINDOW_RADIUS),
                    (target_w, target_h),
                    now,
                    MotionSpec::FULL_EXPAND_MS,
                )
                .with_fade(true),
            );
            self.schedule_animation_frame(window, cx);
            cx.notify();
            return;
        }

        let was_standby = self.stage != FloatingStage::FullPanel;
        if !was_standby || !allow_expand || self.pending_stage_transition {
            cx.notify();
            return;
        }

        let (start_w, start_h) = self.active_capsule_form().logical_size();
        self.capsule_edge_peeked = false;
        self.capsule_drag_sized = false;
        self.capsule_near_snap_edge = false;
        let _ = bump_effect_gen(&self.capsule_form_gen);

        let geom_token = self.cancel_pending_geometry();
        self.pending_stage_transition = true;
        self.hover_expanded_panel = from_hover;
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_shown();
        }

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
        let platform = Arc::clone(&self.runtime.platform);
        let all_monitors = platform.display.all_monitor_work_areas();
        let (caret_rect, caret_work_area) =
            capture_caret_context(platform.as_ref(), cfg.popup_position);
        let (target_panel_origin, from_x, from_y) = if !from_hover
            && cfg.popup_position != WindowPopupPosition::AutoEdge
            && let Some((px_x, px_y)) = compute_popup_visual_origin(PopupPositionInput {
                mode: cfg.popup_position,
                phys_w,
                phys_h,
                margin: phys_margin,
                cursor_pos: platform.display.cursor_screen_pos(),
                cursor_work_area: platform.display.cursor_monitor_work_area(),
                caret_rect,
                caret_work_area,
                remembered_origin: cfg.remembered_window_origin,
                fallback_work_area: platform.display.main_window_monitor_work_area(),
                all_work_areas: &all_monitors,
            }) {
            (Some((px_x, px_y)), 0.0, 0.0)
        } else if let (Some(cap_rect), Some(work)) = (
            platform.window_frame.main_window_visual_rect(),
            platform.display.main_window_monitor_work_area(),
        ) {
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
                    ws.stage = FloatingStage::FullPanel;
                    if ws.page == ActivePage::History && ws.history_snapshot_dirty {
                        ws.history_snapshot_dirty = false;
                        ws.history.update(cx, |h, cx| h.refresh_items(cx));
                    }
                    ws.shell_morph = Some(
                        ShellMorphAnim::new(
                            (from_x, from_y, start_w, start_h, CAPSULE_IDLE_RADIUS),
                            (0.0, 0.0, target_w, target_h, LayoutSpec::WINDOW_RADIUS),
                            (target_w, target_h),
                            Instant::now(),
                            MotionSpec::FULL_EXPAND_MS,
                        )
                        .with_fade(true),
                    );
                });
            });
            if !still_valid {
                return;
            }

            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
            let placed = if let Some((px_x, px_y)) = target_panel_origin {
                platform
                    .window_frame
                    .apply_main_window_visual_bounds(px_x, px_y, phys_w, phys_h, None)
            } else {
                platform
                    .window_frame
                    .resize_main_window_clamped(phys_w, phys_h, None, phys_margin)
                    .is_some()
            };
            if placed {
                platform.window_frame.flush_main_window_paint();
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
                    if !from_hover {
                        if ws.page == ActivePage::Settings {
                            if let Some(settings) = &ws.settings {
                                settings.update(cx, |s, cx| s.focus_self(window, cx));
                            }
                        } else {
                            ws.history.update(cx, |h, cx| h.focus_search(window, cx));
                        }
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

    /// Pre-commits the Settings view for `target` prior to expanding directly from capsule idle.
    pub(super) fn prepare_settings_target_for_capsule_expand(
        &mut self,
        target: SettingsOpenTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.was_slim_before_settings = self.history.read(cx).is_slim();
        self.pre_settings_origin = None;
        self.settings_settled_origin = None;
        let rendered_palette = self.rendered_palette.clone();
        let settings_view = self.ensure_settings_view(window, cx);
        settings_view.update(cx, |s, cx| {
            match target {
                SettingsOpenTarget::Default => s.refresh_active_tab_metrics(),
                SettingsOpenTarget::Tab(tab) => s.select_tab(tab, cx),
                SettingsOpenTarget::ReleaseNotesExpanded => s.open_release_notes_expanded(cx),
            }
            s.set_animated_palette(rendered_palette, cx);
        });
        self.page = ActivePage::Settings;
    }

    /// Transitions from the history panel into the inline Settings center for `target`, expanding
    /// slim width to dual width while strictly preserving the user's current window height.
    pub(super) fn open_settings_target(
        &mut self,
        target: SettingsOpenTarget,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.page == ActivePage::Settings {
            if let Some(settings_view) = &self.settings {
                settings_view.update(cx, |s, cx| match target {
                    SettingsOpenTarget::Default => {}
                    SettingsOpenTarget::Tab(tab) => s.select_tab(tab, cx),
                    SettingsOpenTarget::ReleaseNotesExpanded => s.open_release_notes_expanded(cx),
                });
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
            match target {
                SettingsOpenTarget::Default => s.refresh_active_tab_metrics(),
                SettingsOpenTarget::Tab(tab) => s.select_tab(tab, cx),
                SettingsOpenTarget::ReleaseNotesExpanded => s.open_release_notes_expanded(cx),
            }
            s.set_animated_palette(rendered_palette, cx);
            s.focus_self(window, cx);
        });

        if slim_now || cur_visual_w < self.dual_width() {
            self.spawn_atomic_drawer_expand(
                geom_token,
                cur_h,
                AtomicDrawerExpandTarget::Settings,
                window,
                cx,
            );
        } else {
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            self.page = ActivePage::Settings;
            self.start_page_transition(true, cx);
            cx.notify();
        }
    }

    /// Opens the inline Settings center on an optional `target_tab`, preserving current window height.
    pub fn open_settings(
        &mut self,
        target_tab: Option<SettingsTab>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let target = match target_tab {
            Some(tab) => SettingsOpenTarget::Tab(tab),
            None => SettingsOpenTarget::Default,
        };
        self.open_settings_target(target, window, cx);
    }

    /// Opens the inline Settings center directly in the expanded full-island release notes reader.
    pub fn open_settings_release_notes(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_settings_target(SettingsOpenTarget::ReleaseNotesExpanded, window, cx);
    }

    /// Exits the inline Settings center back to the history panel, restoring slim geometry
    /// smoothly when Settings was entered from slim single-column mode.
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
            let work_area = self
                .runtime
                .platform
                .display
                .main_window_monitor_work_area();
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
            let r = LayoutSpec::WINDOW_RADIUS;
            self.shell_morph = Some(
                ShellMorphAnim::new(
                    (0.0, 0.0, start_dual_w, cur_h, r),
                    (to_x, to_y, slim_w, cur_h, r),
                    (slim_w, cur_h),
                    Instant::now(),
                    MotionSpec::DRAWER_COLLAPSE_MS,
                )
                .with_completion(MorphCompletion::ShrinkToPanel {
                    target_origin,
                    target_width: slim_w,
                    target_height: cur_h,
                    apply_slim: None,
                })
                .with_spring(SpringState::new(0.0, 1.0, SpringConfig::drawer())),
            );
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
}

#[cfg(test)]
mod tests {
    use cbx_shell_fsm::{
        CapsulePlacement, ScreenRect, compute_capsule_collapse_plan,
        compute_panel_bounds_from_capsule,
    };

    #[test]
    fn free_mid_screen_capsule_expand_and_collapse_preserve_exact_pixel_continuity() {
        let work = ScreenRect::from_tuple((0, 0, 1920, 1040));
        let cap_rect = ScreenRect::from_tuple((1820, 60, 1858, 118));
        let placement = CapsulePlacement::Free {
            vis_x: 1820,
            vis_y: 60,
        };
        let (px_x, px_y, offset) =
            compute_panel_bounds_from_capsule(cap_rect, work, placement, None, 700, 440, 12);
        assert_eq!((px_x, px_y), (1208, 12));
        assert_eq!(offset, Some((612, 48)));
        assert_eq!(px_x + 612, cap_rect.left);
        assert_eq!(px_y + 48, cap_rect.top);

        let plan = compute_capsule_collapse_plan(
            ScreenRect::from_tuple((1208, 12, 1908, 452)),
            work,
            placement,
            0,
            16,
            1.0,
        );
        assert_eq!((plan.cap_x, plan.cap_y), (1820, 60));
        assert_eq!((plan.to_local_x, plan.to_local_y), (612.0, 48.0));
        assert!(plan.glide_window.is_none());
    }
}
