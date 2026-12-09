//! Focus arbitration, caret-follow screen probing, blur-to-standby lifecycle, and
//! progressive two-tier standby memory reclamation (`10s` light / `60s` deep).

use std::time::{Duration, Instant};

use cbx_model::{ScreenRect, WindowBlurBehavior, WindowPopupPosition};
use cbx_platform::{PlatformBundle, cleanup_stale_temp_drag_pngs};
use cbx_shell_fsm::{
    BLUR_DEBOUNCE_MS, FOREGROUND_LOCK_CLICK_GRACE_MS, IdleReclaimTier, UnfocusedDismissDecision,
    UnfocusedPanelDismissInput, compute_standby_poll_interval, evaluate_unfocused_panel_dismiss,
    should_close_tray_menu, should_promote_hover_expanded_to_focused,
};
use cbx_ui_primitives::{is_blind_dragging, is_hotkey_held, reset_window_input_arbiter};
use gpui_kit::App;

use crate::image_registry::release_gpu_image;
use crate::platform_bridge::{
    needs_window_active_poll, resolve_panel_focus, should_poll_hover_preview_activation,
    uses_strict_os_foreground_focus,
};
use crate::shell::effect_executor::schedule_hover_popup_restore_main_focus;
use crate::shell::{FloatingStage, ShellController};

/// Resolves live caret screen rectangle and its containing monitor work area when `FollowCaret`
/// popup positioning is configured.
pub(super) fn capture_caret_context(
    platform: &PlatformBundle,
    mode: WindowPopupPosition,
) -> (Option<ScreenRect>, Option<ScreenRect>) {
    if mode != WindowPopupPosition::FollowCaret {
        return (None, None);
    }
    let caret = platform.window_focus.foreground_caret_screen_rect();
    let work = caret.and_then(|(cl, ct, cr, cb)| {
        let cx = cl.saturating_add(cr.saturating_sub(cl) / 2);
        let cy = ct.saturating_add(cb.saturating_sub(ct) / 2);
        platform.display.monitor_work_area_at(cx, cy)
    });
    (caret, work)
}

impl ShellController {
    pub(super) fn is_quiet_standby(&self, cx: &App) -> bool {
        if self.tray_menu_window.is_some()
            || self.context_popup_window.is_some()
            || self.color_loupe_window.is_some()
            || self.hover_preview_visible
            || self.hover_preview_pending.is_some()
            || is_blind_dragging()
            || is_hotkey_held()
        {
            return false;
        }
        let needs_hotkey_poll = self
            .runtime
            .trigger_sm
            .lock()
            .map(|sm| sm.needs_modifier_polling())
            .unwrap_or(false);
        if needs_hotkey_poll {
            return false;
        }
        if self.main_window_hidden {
            return true;
        }
        if self.main_window_opening {
            return false;
        }
        match &self.active_window {
            None => true,
            Some((_, view)) => view.read(cx).is_quiet_capsule_idle(),
        }
    }

    pub(super) fn recommended_poll_interval(&self, cx: &App) -> Duration {
        let active_gesture = self.hover_preview_pending.is_some()
            || self.hover_preview_leave_at.is_some()
            || self.context_popup_window.is_some()
            || self.context_popup_opening
            || self.mouse_hold_active
            || is_blind_dragging()
            || is_hotkey_held();
        let quiet = self.is_quiet_standby(cx);
        let base = compute_standby_poll_interval(active_gesture, quiet, self.idle_reclaim_tier);
        if !active_gesture
            && self
                .runtime
                .snapshot_config()
                .mouse_trigger_button
                .is_enabled()
            && !self.is_full_panel_visible(cx)
        {
            base.min(Duration::from_millis(60))
        } else {
            base
        }
    }

    pub(super) fn enter_standby_for_config(&mut self, cx: &mut App) {
        reset_window_input_arbiter();
        self.close_hover_preview(cx);
        self.close_external_context_menu(cx);
        if self
            .runtime
            .platform
            .window_focus
            .is_own_process_foreground()
        {
            self.runtime.restore_foreground_now();
        }
        self.non_activating_target = None;
        self.runtime
            .platform
            .window_frame
            .set_main_window_no_activate_click(false);
        self.last_window_focused = false;
        self.awaiting_initial_focus = false;
        self.panel_opened_at = None;
        self.blur_started_at = None;
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_hidden();
        }
        if self.main_window_opening && self.active_window.is_none() {
            self.pending_open_standby = true;
            return;
        }
        let cfg = self.runtime.snapshot_config();
        match cfg.blur_behavior {
            WindowBlurBehavior::DockRightCapsule => {
                self.main_window_hidden = false;
                let mut full_images = self.runtime.drain_full_image_cache();
                full_images.extend(self.runtime.take_evicted_gpu_images());
                if let Some((handle, view)) = &self.active_window {
                    let view = view.clone();
                    let _ = handle.update(cx, |_, window, cx| {
                        view.update(cx, |ws, cx| {
                            ws.dismiss_transient_popovers(cx);
                        });
                        if let Some(extra) =
                            view.update(cx, |ws, cx| ws.release_full_preview_image(cx))
                        {
                            full_images.push(extra);
                        }
                        for image in full_images.drain(..) {
                            release_gpu_image(image, Some(window), cx);
                        }
                        view.update(cx, |ws, cx| ws.enter_mini_capsule_idle(window, cx));
                    });
                }
                for image in full_images {
                    release_gpu_image(image, None, cx);
                }
                self.quiet_idle_since = None;
                self.idle_reclaim_tier = IdleReclaimTier::Active;
            }
            WindowBlurBehavior::AutoHide => {
                self.hide_panel(cx);
            }
        }
    }

    /// Light standby reclamation (`10s` quiet capsule/tray): clears lazy `SettingsView`,
    /// parsed `HistoryPanel` preview cache, full-resolution preview images, and editor buffers
    /// while retaining warm thumbnails and the pooled hover popup window for instant re-open.
    pub(super) fn perform_light_idle_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = self.main_window_hidden
            || match &self.active_window {
                None => true,
                Some((_, view)) => view.read(cx).is_quiet_capsule_idle(),
            };
        if !can_reclaim {
            return;
        }
        let mut full_images = self.runtime.drain_full_image_cache();
        full_images.extend(self.runtime.take_evicted_gpu_images());
        if let Some((handle, view)) = &self.active_window {
            let view = view.clone();
            let _ = handle.update(cx, |_, window, cx| {
                if let Some(extra) =
                    view.update(cx, |ws, cx| ws.reclaim_light_idle_caches(window, cx))
                {
                    full_images.push(extra);
                }
                for image in full_images.drain(..) {
                    release_gpu_image(image, Some(window), cx);
                }
                self.runtime.flush_evicted_gpu_images(Some(window), cx);
            });
        } else {
            for image in full_images.drain(..) {
                release_gpu_image(image, None, cx);
            }
            self.runtime.flush_evicted_gpu_images(None, cx);
        }
        for image in full_images {
            release_gpu_image(image, None, cx);
        }
    }

    /// Deep standby reclamation (`60s` quiet capsule/tray): destroys the hidden hover preview
    /// OS window, drops all cached GPU thumbnail textures, shrinks engine caches, cleans stale
    /// drag temp files, and trims the OS process working set.
    pub(super) fn perform_deep_idle_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = self.main_window_hidden
            || match &self.active_window {
                None => true,
                Some((_, view)) => view.read(cx).is_quiet_capsule_idle(),
            };
        if !can_reclaim {
            return;
        }
        self.destroy_hover_preview(cx);

        let mut images = self.runtime.drain_image_cache();
        if let Some((handle, view)) = &self.active_window {
            let view = view.clone();
            let _ = handle.update(cx, |_, window, cx| {
                if let Some(extra) =
                    view.update(cx, |ws, cx| ws.reclaim_deep_idle_caches(window, cx))
                {
                    images.push(extra);
                }
                for image in images.drain(..) {
                    release_gpu_image(image, Some(window), cx);
                }
            });
        }
        for image in images {
            release_gpu_image(image, None, cx);
        }

        self.runtime.reclaim_storage_memory();
        let _ = cleanup_stale_temp_drag_pngs(Duration::from_secs(300));
        self.runtime.platform.system.trim_process_working_set();
    }

    pub(super) fn handle_after_paste(&mut self, cx: &mut App) {
        self.close_hover_preview(cx);
        // Stage 1: Restore OS foreground focus to the last captured external target on the UI
        // thread BEFORE hiding the resident panel so ClipboardX still holds Win32 foreground rights.
        self.runtime.restore_foreground_now();
        let is_pinned = !self.main_window_hidden
            && self
                .active_window
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).is_window_pinned());
        if !is_pinned {
            let cfg = self.runtime.snapshot_config();
            if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                self.hide_panel(cx);
            } else {
                self.suppress_focus_expand_until =
                    Some(Instant::now() + Duration::from_millis(420));
                self.last_window_focused = false;
                self.blur_started_at = None;
                self.enter_standby_for_config(cx);
            }
        }
        // Stage 2: Launch background foreground verification and synthetic paste injection if queued.
        self.runtime.dispatch_pending_auto_paste();
    }

    pub(super) fn poll_tray_menu_focus(&mut self, cx: &mut App) {
        let Some((handle, opened_at)) = self.tray_menu_window else {
            return;
        };
        let platform = &self.runtime.platform;
        let any_mouse_down = platform.input.is_any_mouse_button_down();
        let mouse_just_pressed = any_mouse_down && !self.last_any_mouse_down;
        self.last_any_mouse_down = any_mouse_down;

        let mut still_active = false;
        let ok = handle
            .update(cx, |_, window, _| {
                still_active = window.is_window_active();
            })
            .is_ok();
        if !ok {
            self.tray_menu_window = None;
            platform.window_focus.reset_tray_popup_window();
            return;
        }

        let elapsed = opened_at.elapsed();
        let strict_os_fg = uses_strict_os_foreground_focus();
        let os_fg = if strict_os_fg {
            platform.window_focus.is_own_process_foreground()
        } else {
            true
        };
        let cursor_over_tray = if mouse_just_pressed {
            platform.window_focus.is_cursor_over_tray_menu()
        } else {
            None
        };

        if should_close_tray_menu(
            elapsed,
            strict_os_fg,
            os_fg,
            still_active,
            mouse_just_pressed,
            cursor_over_tray,
        ) {
            self.close_tray_menu(cx);
        }
    }

    pub(super) fn poll_focus_and_docking(&mut self, cx: &mut App) {
        if self.tray_menu_window.is_some()
            || self.color_loupe_window.is_some()
            || self.color_loupe_opening
        {
            return;
        }
        if self.context_popup_window.is_some() || self.context_popup_opening {
            let hover_expanded = !self.main_window_hidden
                && self
                    .active_window
                    .as_ref()
                    .is_some_and(|(_, view)| view.read(cx).hover_expanded_panel);
            if !hover_expanded || self.context_popup_opening {
                return;
            }
            if let Some((handle, view)) = self.active_window.as_ref().cloned() {
                let now = Instant::now();
                let over_preview = self.is_pointer_over_hover_preview(cx);
                let over_context = self
                    .runtime
                    .platform
                    .window_focus
                    .is_cursor_over_tray_menu()
                    .unwrap_or(false);
                let cursor_over_any = self
                    .runtime
                    .platform
                    .window_focus
                    .is_cursor_over_main_window()
                    .map(|over_main| over_main || over_preview || over_context);
                let mut started_collapse = false;
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        let _ = ws.tick_capsule_hover(now, cursor_over_any, window, cx);
                        started_collapse = ws.shell_morph.is_some_and(|m| m.is_closing_to_idle());
                    });
                });
                if started_collapse {
                    self.close_external_context_menu(cx);
                }
            }
            return;
        }
        if is_blind_dragging() {
            if !self.runtime.platform.input.is_left_mouse_button_down()
                && let Some((handle, view)) = self.active_window.as_ref().cloned()
            {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        ws.finish_blind_drag(window, cx);
                        cx.notify();
                    });
                });
            } else {
                return;
            }
        }

        let os_fg = self
            .runtime
            .platform
            .window_focus
            .is_own_process_foreground();

        if !os_fg {
            self.runtime.remember_foreground_window();
        }
        if self.main_window_hidden {
            return;
        }

        let Some((handle, view)) = self.active_window.as_ref().cloned() else {
            return;
        };

        let now = Instant::now();
        let cfg = self.runtime.snapshot_config();

        let (
            ws_stage,
            ws_pointer_over,
            ws_hover_entered,
            ws_hover_left,
            ws_hover_expanded,
            ws_closing_to_idle,
            on_settings,
            window_pinned,
        ) = {
            let ws = view.read(cx);
            (
                ws.stage,
                ws.is_pointer_over,
                ws.hover_entered_at,
                ws.hover_left_at,
                ws.hover_expanded_panel,
                ws.shell_morph.is_some_and(|m| m.is_closing_to_idle()),
                ws.is_on_settings(),
                ws.is_window_pinned(),
            )
        };

        let in_capsule = ws_stage == FloatingStage::MiniCapsuleIdle;
        let over_preview = self.is_pointer_over_hover_preview(cx);
        let cursor_over_opt = self
            .runtime
            .platform
            .window_focus
            .is_cursor_over_main_window()
            .map(|over_main| over_main || over_preview);
        let hover_state_changed = cursor_over_opt.is_some_and(|over| over != ws_pointer_over);
        let capsule_timer_pending = (in_capsule && ws_pointer_over && ws_hover_entered.is_some())
            || (ws_stage == FloatingStage::FullPanel
                && ws_hover_expanded
                && !window_pinned
                && !ws_pointer_over
                && ws_hover_left.is_some());

        let mut left_window = false;
        let mut blur_exempt =
            on_settings || window_pinned || self.runtime.has_active_modal_dialog();
        if os_fg {
            self.runtime.platform.window_frame.remember_main_window();
        }
        let now_focused = {
            let need_window_update =
                needs_window_active_poll(hover_state_changed, capsule_timer_pending, os_fg);
            let mut main_active = false;
            if need_window_update {
                let ok = handle
                    .update(cx, |_, window, cx| {
                        main_active = window.is_window_active();
                        blur_exempt = view.read(cx).is_blur_exempt(cx);
                        if hover_state_changed || capsule_timer_pending {
                            view.update(cx, |ws, cx| {
                                left_window =
                                    ws.tick_capsule_hover(now, cursor_over_opt, window, cx);
                            });
                        }
                    })
                    .is_ok();
                if !ok {
                    self.active_window = None;
                    self.main_window_hidden = false;
                    if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                        sm.mark_hidden();
                    }
                    self.close_hover_preview(cx);
                    return;
                }
            }
            let mut preview_active = false;
            if should_poll_hover_preview_activation()
                && self.hover_preview_visible
                && let Some((preview_handle, _)) = self.hover_preview_window.as_ref().cloned()
            {
                let _ = preview_handle.update(cx, |_, window, _| {
                    preview_active = window.is_window_active();
                });
            }
            resolve_panel_focus(os_fg, main_active, preview_active)
        };

        if left_window && self.hover_preview_visible && !over_preview {
            self.hover_preview_keyboard_pinned = false;
            self.hover_preview_leave_at.get_or_insert(now);
        }

        let any_mouse_down = self.runtime.platform.input.is_any_mouse_button_down();
        let mouse_just_pressed = any_mouse_down && !self.last_any_mouse_down;
        self.last_any_mouse_down = any_mouse_down;

        if !in_capsule
            && os_fg
            && !over_preview
            && !any_mouse_down
            && self
                .runtime
                .platform
                .window_focus
                .is_cursor_over_main_window()
                == Some(true)
        {
            schedule_hover_popup_restore_main_focus(&self.hover_op_gen, cx);
        }

        // Dismiss transient popovers immediately whenever clicking outside the panel or losing focus.
        if !in_capsule && (!now_focused || (mouse_just_pressed && cursor_over_opt == Some(false))) {
            let _ = handle.update(cx, |_, _, cx| {
                view.update(cx, |ws, cx| {
                    ws.dismiss_transient_popovers(cx);
                });
            });
        }

        if !any_mouse_down {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    ws.commit_user_resize_if_armed(window, cx);
                });
            });
            let pending_h = view.update(cx, |ws, _| ws.take_pending_height_persist());
            if let Some(h) = pending_h {
                self.runtime.persist_window_height(Some(h));
            }
            let pending_w = view.update(cx, |ws, _| ws.take_pending_width_persist());
            if let Some((is_slim, w)) = pending_w {
                self.runtime.persist_window_width(is_slim, Some(w));
            }
        }

        if now_focused {
            self.blur_started_at = None;
            self.awaiting_initial_focus = false;
            if ws_hover_expanded && !in_capsule {
                let mut promoted = false;
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        if should_promote_hover_expanded_to_focused(
                            ws.hover_expand_lock_state(window, cx),
                        ) {
                            promoted = true;
                            let allow_expand = self
                                .suppress_focus_expand_until
                                .is_none_or(|until| now >= until);
                            ws.restore_full_panel(allow_expand, false, window, cx);
                        }
                    });
                });
                if promoted {
                    self.non_activating_target = None;
                    self.runtime
                        .platform
                        .window_frame
                        .set_main_window_no_activate_click(false);
                    self.last_window_focused = true;
                } else {
                    self.runtime
                        .platform
                        .window_frame
                        .set_main_window_no_activate_click(true);
                    self.last_window_focused = true;
                }
            } else {
                if self.non_activating_target.take().is_some() {
                    self.runtime
                        .platform
                        .window_frame
                        .set_main_window_no_activate_click(false);
                }
                if !self.last_window_focused {
                    self.last_window_focused = true;
                    let allow_expand = !in_capsule
                        && self
                            .suppress_focus_expand_until
                            .is_none_or(|until| now >= until);
                    let _ = handle.update(cx, |_, window, cx| {
                        view.update(cx, |ws, cx| {
                            ws.restore_full_panel(allow_expand, false, window, cx);
                        });
                    });
                }
            }
        } else {
            // Keep mouse clicks non-activating while hovered from the capsule or while targeting
            // a focus-sensitive transient popup (e.g. a browser extension popup).
            let keep_no_activate =
                !in_capsule && (ws_hover_expanded || self.non_activating_target.is_some());
            self.runtime
                .platform
                .window_frame
                .set_main_window_no_activate_click(keep_no_activate);

            let in_open_blur_suppress_window =
                self.suppress_blur_until.is_some_and(|until| now < until);
            if let Some(transient_tok) = self.non_activating_target
                && !in_capsule
            {
                if blur_exempt || on_settings || in_open_blur_suppress_window {
                    return;
                }
                let clicked_outside =
                    cursor_over_opt == Some(false) && !over_preview && mouse_just_pressed;
                let grace_elapsed = self
                    .panel_opened_at
                    .is_none_or(|opened| now.duration_since(opened) >= Duration::from_millis(240));
                let popup_closed_or_switched = grace_elapsed
                    && !self
                        .runtime
                        .platform
                        .window_focus
                        .is_foreground_window(transient_tok);
                if clicked_outside || popup_closed_or_switched {
                    self.non_activating_target = None;
                    self.runtime
                        .platform
                        .window_frame
                        .set_main_window_no_activate_click(false);
                    if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                        self.hide_panel(cx);
                    } else {
                        self.enter_standby_for_config(cx);
                    }
                }
                return;
            }

            let clicked_outside =
                cursor_over_opt == Some(false) && !over_preview && mouse_just_pressed;
            let outside_click_grace_elapsed = self.panel_opened_at.is_none_or(|opened| {
                now.duration_since(opened) >= Duration::from_millis(FOREGROUND_LOCK_CLICK_GRACE_MS)
            });
            let blur_debounce_elapsed = self.blur_started_at.is_some_and(|since| {
                now.duration_since(since) >= Duration::from_millis(BLUR_DEBOUNCE_MS)
            });

            match evaluate_unfocused_panel_dismiss(UnfocusedPanelDismissInput {
                in_capsule,
                closing_to_idle: ws_closing_to_idle,
                hover_expanded: ws_hover_expanded,
                blur_exempt,
                on_settings,
                in_open_blur_suppress_window,
                last_window_focused: self.last_window_focused,
                blur_debounce_elapsed,
                clicked_outside,
                outside_click_grace_elapsed,
            }) {
                UnfocusedDismissDecision::ExemptResetFocus => {
                    self.blur_started_at = None;
                    self.last_window_focused = false;
                }
                UnfocusedDismissDecision::KeepOpen => {}
                UnfocusedDismissDecision::ArmOrWaitBlurDebounce => {
                    let _ = self.blur_started_at.get_or_insert(now);
                }
                UnfocusedDismissDecision::DismissNow => {
                    self.last_window_focused = false;
                    self.awaiting_initial_focus = false;
                    self.panel_opened_at = None;
                    self.blur_started_at = None;
                    if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                        self.hide_panel(cx);
                    } else {
                        self.enter_standby_for_config(cx);
                    }
                }
            }
        }
    }
}
