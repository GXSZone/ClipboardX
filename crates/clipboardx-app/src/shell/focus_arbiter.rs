//! Focus arbitration, blur-to-standby lifecycle, tiered idle reclamation, and multi-monitor
//! remembered-origin reclamping for `ShellController`.

use std::time::{Duration, Instant};

use clipboardx_model::WindowBlurBehavior;
use clipboardx_platform::{
    cleanup_stale_temp_drag_pngs, foreground_caret_screen_rect, is_any_mouse_button_down,
    is_cursor_over_own_window, is_cursor_over_tray_menu, is_left_mouse_button_down,
    is_own_process_foreground, monitor_work_area_at, remember_own_window_hwnd,
    reset_transient_popup_hwnd, trim_process_working_set,
};
use gpui_kit::App;

use crate::icons::{is_blind_dragging, is_hotkey_held, reset_window_input_arbiter};
use crate::shell::{
    FloatingStage, IDLE_DEEP_RECLAIM_SECS, IDLE_LIGHT_RECLAIM_SECS, ShellController, policy,
};
use crate::state::release_gpu_image;

pub(super) type ScreenRectI32 = (i32, i32, i32, i32);

/// Resolves live caret screen rect and its containing monitor work area when `FollowCaret` is active.
pub(super) fn capture_caret_context(
    mode: clipboardx_model::WindowPopupPosition,
) -> (Option<ScreenRectI32>, Option<ScreenRectI32>) {
    if mode != clipboardx_model::WindowPopupPosition::FollowCaret {
        return (None, None);
    }
    let caret = foreground_caret_screen_rect();
    let work = caret.and_then(|(cl, ct, cr, cb)| {
        let cx = cl + (cr - cl) / 2;
        let cy = ct + (cb - ct) / 2;
        monitor_work_area_at(cx, cy)
    });
    (caret, work)
}

/// Grace period before outside mouse clicks dismiss a freshly opened tray menu.
pub(super) const TRAY_MENU_OUTSIDE_CLICK_GRACE_MS: u64 = 80;

/// Grace period before focus-loss polling dismisses a freshly opened tray menu while the OS
/// settles foreground activation.
pub(super) const TRAY_MENU_FOCUS_BLUR_GRACE_MS: u64 = 220;

/// Evaluates whether the custom tray context menu should close based on outside clicks and focus.
pub(super) fn should_close_tray_menu(
    elapsed: Duration,
    strict_os_foreground_focus: bool,
    os_fg: bool,
    window_active: bool,
    mouse_just_pressed: bool,
    cursor_over_tray: Option<bool>,
) -> bool {
    if elapsed >= Duration::from_millis(TRAY_MENU_OUTSIDE_CLICK_GRACE_MS)
        && mouse_just_pressed
        && cursor_over_tray == Some(false)
    {
        return true;
    }
    if elapsed < Duration::from_millis(TRAY_MENU_FOCUS_BLUR_GRACE_MS) {
        return false;
    }
    if strict_os_foreground_focus {
        !os_fg || !window_active
    } else {
        !window_active
    }
}

/// Evaluates whether a focus-blur event should dismiss/collapse the main window.
pub(super) fn should_dismiss_on_blur(blur_exempt: bool, on_settings: bool) -> bool {
    !blur_exempt && !on_settings
}

/// Validates a persisted window origin `(rx, ry)` against all currently online monitor work areas.
///
/// - When the remembered panel rectangle still visibly intersects an online monitor (`>= 48px`
///   inside that monitor's bounds), clamps `(rx, ry)` cleanly within that monitor's work area.
/// - When the remembered monitor was unplugged or the origin now lies out of bounds, forces the
///   panel back inside `active_work_area` (current cursor monitor or primary monitor) so it never
///   opens off-screen as an invisible ghost window.
pub(crate) fn clamp_remembered_origin_to_online_monitors(
    remembered: (i32, i32),
    phys_w: i32,
    phys_h: i32,
    margin: i32,
    all_work_areas: &[ScreenRectI32],
    active_work_area: ScreenRectI32,
) -> (i32, i32) {
    let (rx, ry) = remembered;
    let pad = 48;
    let visible_on = |&(ml, mt, mr, mb): &ScreenRectI32| {
        rx + phys_w > ml + pad && rx < mr - pad && ry + phys_h > mt + pad && ry < mb - pad
    };

    if let Some((ml, mt, mr, mb)) = all_work_areas.iter().copied().find(visible_on) {
        let min_x = ml + margin;
        let max_x = (mr - phys_w - margin).max(min_x);
        let min_y = mt + margin;
        let max_y = (mb - phys_h - margin).max(min_y);
        return (rx.clamp(min_x, max_x), ry.clamp(min_y, max_y));
    }

    let (wl, wt, wr, wb) = active_work_area;
    let min_x = wl + margin;
    let max_x = (wr - phys_w - margin).max(min_x);
    let min_y = wt + margin;
    let max_y = (wb - phys_h - margin).max(min_y);

    if all_work_areas.is_empty() && visible_on(&active_work_area) {
        return (rx.clamp(min_x, max_x), ry.clamp(min_y, max_y));
    }

    // Remembered monitor was unplugged or coordinates are out of range: recenter on active monitor.
    let cx = (wl + (wr - wl - phys_w) / 2).clamp(min_x, max_x);
    let cy = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
    (cx, cy)
}

/// Progressive memory reclamation tiers while resting quietly in capsule or tray standby.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IdleReclaimTier {
    /// Active panel or quiet for `< 10s`.
    Active,
    /// Quiet for `>= 10s`: lazy `SettingsView`, `item_cache` parsed previews, and editor buffers cleared.
    LightReclaimed,
    /// Quiet for `>= 60s`: hidden hover preview HWND destroyed, GPU thumbnail atlas dropped,
    /// SQLite page caches shrunk, and OS working set trimmed.
    DeepReclaimed,
}

/// Evaluates whether a quiet standby duration crosses into the next reclamation tier.
pub(super) fn next_idle_reclaim_tier(
    current: IdleReclaimTier,
    idle_elapsed: Duration,
) -> Option<IdleReclaimTier> {
    match current {
        IdleReclaimTier::Active if idle_elapsed >= Duration::from_secs(IDLE_LIGHT_RECLAIM_SECS) => {
            Some(IdleReclaimTier::LightReclaimed)
        }
        IdleReclaimTier::LightReclaimed
            if idle_elapsed >= Duration::from_secs(IDLE_DEEP_RECLAIM_SECS) =>
        {
            Some(IdleReclaimTier::DeepReclaimed)
        }
        _ => None,
    }
}

/// Adaptive event-pump interval policy that runs at 60Hz during active pointer/hotkey gestures
/// and backs off progressively in quiet capsule/tray standby to eliminate idle CPU wakeups.
pub(super) fn compute_standby_poll_interval(
    active_gesture: bool,
    quiet_standby: bool,
    tier: IdleReclaimTier,
) -> Duration {
    if active_gesture {
        Duration::from_millis(16)
    } else if !quiet_standby {
        Duration::from_millis(32)
    } else {
        match tier {
            IdleReclaimTier::Active => Duration::from_millis(120),
            IdleReclaimTier::LightReclaimed => Duration::from_millis(240),
            IdleReclaimTier::DeepReclaimed => Duration::from_millis(360),
        }
    }
}

impl ShellController {
    pub(super) fn is_quiet_standby(&self, cx: &App) -> bool {
        if self.tray_menu_window.is_some()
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
        match &self.active_window {
            None => true,
            Some((_, view)) => view.read(cx).is_quiet_capsule_idle(),
        }
    }

    pub(super) fn recommended_poll_interval(&self, cx: &App) -> Duration {
        let active_gesture = self.hover_preview_pending.is_some()
            || self.hover_preview_leave_at.is_some()
            || is_blind_dragging()
            || is_hotkey_held();
        let quiet = self.is_quiet_standby(cx);
        compute_standby_poll_interval(active_gesture, quiet, self.idle_reclaim_tier)
    }

    pub(super) fn enter_standby_for_config(&mut self, cx: &mut App) {
        reset_window_input_arbiter();
        self.close_hover_preview(cx);
        self.last_window_focused = false;
        self.awaiting_initial_focus = false;
        self.panel_opened_at = None;
        self.blur_started_at = None;
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_hidden();
        }
        let cfg = self.runtime.snapshot_config();
        match cfg.blur_behavior {
            WindowBlurBehavior::DockRightCapsule => {
                let mut full_images = self.runtime.drain_full_image_cache();
                full_images.extend(self.runtime.take_evicted_gpu_images());
                if let Some((handle, view)) = &self.active_window {
                    let view = view.clone();
                    let _ = handle.update(cx, |_, window, cx| {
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

    /// Tier-1 standby reclamation (`10s` quiet capsule/tray): clears lazy `SettingsView`,
    /// `HistoryPanel` parsed `item_cache`, full-resolution preview images, and text/editor buffers
    /// while retaining warm thumbnails and the pooled hover popup HWND for instant re-open.
    pub(super) fn perform_light_idle_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = match &self.active_window {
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

    /// Tier-2 deep standby reclamation (`60s` quiet capsule/tray): destroys the hidden hover
    /// preview native window (freeing its resident DXGI SwapChain), drops all GPU thumbnail
    /// textures via `window.drop_image` + `remove_asset`, shrinks SQLite page caches, and trims
    /// the OS process working set.
    pub(super) fn perform_deep_idle_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = match &self.active_window {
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
        trim_process_working_set();
    }

    pub(super) fn handle_after_paste(&mut self, cx: &mut App) {
        self.close_hover_preview(cx);
        let is_pinned = self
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
        // Stage 1: Always restore focus to the previous external application on the UI thread
        // once the panel has yielded focus (works even in CopyOnly mode, without Accessibility
        // permission, or when macOS Secure Event Input is active).
        self.runtime.restore_foreground_now();
        // Stage 2: Launch background target verification, transient Secure Input grace check,
        // modifier release wait, and synthetic paste injection if AutoPaste was queued.
        self.runtime.dispatch_pending_auto_paste();
    }

    pub(super) fn poll_tray_menu_focus(&mut self, cx: &mut App) {
        let Some((handle, opened_at)) = self.tray_menu_window else {
            return;
        };
        let any_mouse_down = is_any_mouse_button_down();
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
            reset_transient_popup_hwnd();
            return;
        }

        let elapsed = opened_at.elapsed();
        let strict_os_fg = policy::uses_strict_os_foreground_focus();
        let os_fg = if strict_os_fg {
            is_own_process_foreground()
        } else {
            true
        };
        let cursor_over_tray = if mouse_just_pressed {
            is_cursor_over_tray_menu()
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
        if self.tray_menu_window.is_some() {
            return;
        }
        if is_blind_dragging() {
            if !is_left_mouse_button_down()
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

        let os_fg = is_own_process_foreground();

        if !os_fg {
            self.runtime.remember_foreground_window();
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
                ws.is_on_settings(),
                ws.is_window_pinned(),
            )
        };

        let in_capsule = ws_stage == FloatingStage::MiniCapsuleIdle;
        let over_preview = self.is_pointer_over_hover_preview(cx);
        let cursor_over_opt =
            is_cursor_over_own_window().map(|over_main| over_main || over_preview);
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
            remember_own_window_hwnd();
        }
        let now_focused = {
            let need_window_update =
                policy::needs_window_active_poll(hover_state_changed, capsule_timer_pending, os_fg);
            let mut main_active = false;
            if need_window_update {
                let ok = handle
                    .update(cx, |_, window, cx| {
                        main_active = window.is_window_active();
                        blur_exempt = view.update(cx, |ws, cx| ws.is_blur_exempt(window, cx));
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
                    if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                        sm.mark_hidden();
                    }
                    self.close_hover_preview(cx);
                    return;
                }
            }
            let mut preview_active = false;
            if policy::should_poll_hover_preview_activation()
                && self.hover_preview_visible
                && let Some((preview_handle, _)) = self.hover_preview_window.as_ref().cloned()
            {
                let _ = preview_handle.update(cx, |_, window, _| {
                    preview_active = window.is_window_active();
                });
            }
            policy::resolve_panel_focus(os_fg, main_active, preview_active)
        };

        if left_window && self.hover_preview_visible && !over_preview {
            self.hover_preview_keyboard_pinned = false;
            self.hover_preview_leave_at.get_or_insert(now);
        }

        let any_mouse_down = is_any_mouse_button_down();
        let mouse_just_pressed = any_mouse_down && !self.last_any_mouse_down;
        self.last_any_mouse_down = any_mouse_down;

        if !in_capsule
            && !over_preview
            && !any_mouse_down
            && is_cursor_over_own_window() == Some(true)
        {
            cx.spawn(async move |_| {
                clipboardx_platform::restore_main_window_focus_from_hover_preview();
            })
            .detach();
        }

        // Immediately dismiss transient popovers (context menu / group dropdown) whenever the user
        // clicks outside the panel or the window loses foreground focus, even while pinned on top.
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
        } else {
            if !should_dismiss_on_blur(blur_exempt, on_settings) {
                self.blur_started_at = None;
                self.last_window_focused = false;
                return;
            }
            if self.suppress_blur_until.is_some_and(|until| now < until) {
                return;
            }
            if self.last_window_focused {
                let blur_since = *self.blur_started_at.get_or_insert(now);
                if now.duration_since(blur_since) < Duration::from_millis(120) {
                    return;
                }
                self.last_window_focused = false;
                self.awaiting_initial_focus = false;
                if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                    self.hide_panel(cx);
                } else if !in_capsule {
                    self.enter_standby_for_config(cx);
                }
            } else if self.awaiting_initial_focus && !in_capsule {
                // When launched or woken while an elevated terminal/IDE holds Windows foreground
                // lock, keep the panel visibly open instead of auto-collapsing after 500ms; only
                // dismiss on a fresh rising-edge mouse click outside the panel after grace period.
                let grace_elapsed = self
                    .panel_opened_at
                    .is_none_or(|opened| now.duration_since(opened) >= Duration::from_millis(600));
                let clicked_outside =
                    cursor_over_opt == Some(false) && !over_preview && mouse_just_pressed;
                if grace_elapsed && clicked_outside {
                    self.awaiting_initial_focus = false;
                    self.panel_opened_at = None;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_dismiss_respects_settings_and_exemption_guards() {
        assert!(should_dismiss_on_blur(false, false));
        assert!(!should_dismiss_on_blur(true, false));
        assert!(!should_dismiss_on_blur(false, true));
        assert!(!should_dismiss_on_blur(true, true));
    }

    #[test]
    fn tiered_idle_reclamation_transitions_at_10s_and_60s() {
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::Active, Duration::from_secs(9)),
            None
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::Active, Duration::from_secs(10)),
            Some(IdleReclaimTier::LightReclaimed)
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::LightReclaimed, Duration::from_secs(59)),
            None
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::LightReclaimed, Duration::from_secs(60)),
            Some(IdleReclaimTier::DeepReclaimed)
        );
        assert_eq!(
            next_idle_reclaim_tier(IdleReclaimTier::DeepReclaimed, Duration::from_secs(600)),
            None
        );
    }

    #[test]
    fn standby_poll_interval_backs_off_progressively_while_idle() {
        assert_eq!(
            compute_standby_poll_interval(true, false, IdleReclaimTier::Active),
            Duration::from_millis(16)
        );
        assert_eq!(
            compute_standby_poll_interval(false, false, IdleReclaimTier::Active),
            Duration::from_millis(32)
        );
        assert_eq!(
            compute_standby_poll_interval(false, true, IdleReclaimTier::Active),
            Duration::from_millis(120)
        );
        assert_eq!(
            compute_standby_poll_interval(false, true, IdleReclaimTier::LightReclaimed),
            Duration::from_millis(240)
        );
        assert_eq!(
            compute_standby_poll_interval(false, true, IdleReclaimTier::DeepReclaimed),
            Duration::from_millis(360)
        );
    }

    #[test]
    fn external_monitor_unplug_reclamps_remembered_origin_onto_active_work_area() {
        let primary = (0, 0, 1920, 1040);
        let online_only_primary = [primary];

        // Remembered position on an unplugged right-hand 4K monitor -> recentered onto primary.
        assert_eq!(
            clamp_remembered_origin_to_online_monitors(
                (2600, 300),
                680,
                420,
                12,
                &online_only_primary,
                primary,
            ),
            ((1920 - 680) / 2, (1040 - 420) / 2)
        );

        // Remembered position on an unplugged negative-coordinate left monitor -> recentered onto primary.
        assert_eq!(
            clamp_remembered_origin_to_online_monitors(
                (-1600, 220),
                680,
                420,
                12,
                &online_only_primary,
                primary,
            ),
            ((1920 - 680) / 2, (1040 - 420) / 2)
        );

        // Remembered position on an unplugged monitor even when `all_work_areas` is empty -> never returns off-screen coords.
        assert_eq!(
            clamp_remembered_origin_to_online_monitors((3840, -900), 680, 420, 12, &[], primary,),
            ((1920 - 680) / 2, (1040 - 420) / 2)
        );

        // Remembered position on a still-connected secondary monitor -> preserved & clamped inside that monitor.
        let dual = [primary, (1920, 0, 3840, 1040)];
        assert_eq!(
            clamp_remembered_origin_to_online_monitors((2100, 200), 680, 420, 12, &dual, primary),
            (2100, 200)
        );
        // Slightly overflowing right edge of connected secondary monitor -> clamped inward cleanly.
        assert_eq!(
            clamp_remembered_origin_to_online_monitors((3400, 200), 680, 420, 12, &dual, primary),
            (3840 - 680 - 12, 200)
        );
    }

    #[test]
    fn tray_menu_closes_on_outside_click_and_strict_os_foreground_loss() {
        let early = Duration::from_millis(40);
        let after_click_grace = Duration::from_millis(100);
        let after_blur_grace = Duration::from_millis(260);

        // Within initial 80ms launch grace: never closes prematurely.
        assert!(!should_close_tray_menu(
            early,
            true,
            false,
            false,
            true,
            Some(false),
        ));

        // Outside click after 80ms closes immediately even if GPUI cached `window_active == true`
        // and the OS still reports our process as foreground (e.g. clicking transparent shadow or
        // clicking desktop/taskbar behind a stale active flag).
        assert!(should_close_tray_menu(
            after_click_grace,
            true,
            true,
            true,
            true,
            Some(false),
        ));

        // Clicking inside the visible tray menu card must NOT dismiss before row handlers run.
        assert!(!should_close_tray_menu(
            after_click_grace,
            true,
            true,
            true,
            true,
            Some(true),
        ));

        // On strict OS foreground platforms (Windows), losing OS foreground after blur grace
        // dismisses the tray menu even when GPUI's cached `window_active` remains stuck `true`.
        assert!(should_close_tray_menu(
            after_blur_grace,
            true,
            false,
            true,
            false,
            None,
        ));

        // When both OS foreground and GPUI activation stay healthy, menu remains open.
        assert!(!should_close_tray_menu(
            after_blur_grace,
            true,
            true,
            true,
            false,
            None,
        ));

        // On non-strict platforms (macOS), rely on `window_active` so activation changes dismiss cleanly.
        assert!(!should_close_tray_menu(
            after_blur_grace,
            false,
            false,
            true,
            false,
            None,
        ));
        assert!(should_close_tray_menu(
            after_blur_grace,
            false,
            false,
            false,
            false,
            None,
        ));
    }
}
