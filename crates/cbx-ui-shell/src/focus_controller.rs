//! Focus arbitration, caret-follow screen probing, blur-to-standby lifecycle, and
//! progressive two-tier standby memory reclamation (`10s` light / `60s` deep).

use std::time::{Duration, Instant};

use cbx_domain::{
    PassivePanelKeyEvent, ScreenRect, ShortcutAction, WindowBlurBehavior, WindowPopupPosition,
};
use cbx_platform::{PlatformBundle, cleanup_stale_temp_drag_pngs};
use cbx_shell_fsm::{
    ACTIVE_INPUT_PROMOTION_BLUR_SUPPRESS_MS, BLUR_DEBOUNCE_MS,
    DEEP_IDLE_POST_TEARDOWN_TRIM_DELAY_MS, DeepIdleWindowTeardownInput,
    FOREGROUND_LOCK_CLICK_GRACE_MS, IdleReclaimTier, MouseHoldOutcome,
    PASSIVE_OVERLAY_OUTSIDE_CLICK_GRACE_MS, PanelFocusMode, PassiveOverlayPollDecision,
    PassiveOverlayPollInput, TransientPopoverPollInput, UnfocusedDismissDecision,
    UnfocusedPanelDismissInput, compute_standby_poll_interval, evaluate_passive_overlay_poll,
    evaluate_unfocused_panel_dismiss, merge_panel_cursor_coverage, next_idle_reclaim_tier,
    resolve_visible_panel_topmost, should_close_tray_menu,
    should_dismiss_transient_popovers_on_poll, should_reset_idle_reclaim_on_history_change,
    should_run_standby_background_trim, should_teardown_hidden_main_window_on_deep_idle,
};
use cbx_ui_primitives::{
    is_blind_dragging, is_hotkey_held, reset_window_input_arbiter,
    take_active_input_promotion_request,
};
use gpui_kit::App;

use crate::effect_executor::{
    MainWindowShowAction, bump_effect_gen, schedule_main_window_placement,
};
use crate::focus_poll::{
    ActiveWindowPollWindow, PanelPollFrame, PointerPollRequest, UnfocusedPollFlags,
};
use crate::{FloatingStage, ShellController};
use cbx_runtime::image_registry::release_gpu_image;
use cbx_ui_core::platform_bridge::{
    effective_blur_behavior, static_capabilities, uses_strict_os_foreground_focus,
};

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

    /// Standby check used by idle memory reclamation timers, ignoring passive capture-pulse
    /// feedback so background copies cannot starve 10s light / 60s deep standby reclamation.
    pub(super) fn is_quiet_standby_for_reclaim(&self, cx: &App) -> bool {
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
        if self.main_window_hidden {
            return true;
        }
        if self.main_window_opening {
            return false;
        }
        match &self.active_window {
            None => true,
            Some((_, view)) => view.read(cx).is_capsule_standby_for_reclaim(),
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
        let mut interval = if !active_gesture
            && self
                .runtime
                .config()
                .snapshot_config()
                .portable
                .mouse_trigger_button
                .is_enabled()
            && !self.is_full_panel_visible(cx)
        {
            base.min(Duration::from_millis(60))
        } else {
            base
        };
        if !self.runtime.is_ephemeral_ui_worker()
            && self.runtime.has_degraded_background_supervisors()
        {
            interval = interval.min(Duration::from_secs(2));
        }
        interval
    }

    pub(super) fn enter_standby_for_config(&mut self, cx: &mut App) {
        reset_window_input_arbiter();
        self.close_hover_preview(cx);
        self.scrub_pooled_hover_preview_for_standby_or_lock(cx);
        self.close_external_context_menu(cx);
        if self
            .runtime
            .platform
            .window_focus
            .is_own_process_foreground()
        {
            self.runtime.paste().restore_foreground_now();
        }
        self.runtime.platform.input.disarm_passive_overlay_capture();
        self.panel_focus_mode = PanelFocusMode::PassiveOverlay;
        self.passive_anchor_target = None;
        self.runtime
            .platform
            .window_frame
            .set_main_window_no_activate_click(true);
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
        let cfg = self.runtime.config().snapshot_config();
        match effective_blur_behavior(&cfg) {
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
                self.standby_background_dirty_since = None;
                self.idle_reclaim_tier = IdleReclaimTier::Active;
            }
            WindowBlurBehavior::AutoHide => {
                self.hide_panel(cx);
            }
        }
    }

    /// Explicitly dismisses the visible full panel (via `Esc`, global toggle hotkey, tray toggle,
    /// or CLI `--toggle`), clearing any temporary window pin first so the brand icon resets cleanly
    /// and then parking into the docked mini-capsule or hiding to the tray per user config.
    pub(super) fn dismiss_panel_explicitly(&mut self, suppress_ms: u64, cx: &mut App) {
        if let Some((handle, view)) = self.active_window.as_ref().cloned() {
            let _ = handle.update(cx, |_, _, cx| {
                view.update(cx, |ws, cx| {
                    if ws.is_window_pinned() {
                        ws.set_window_pinned(false, cx);
                    }
                });
            });
        }
        cbx_runtime::perf_trace::mark("dismiss_panel");
        if effective_blur_behavior(&self.runtime.config().snapshot_config())
            == WindowBlurBehavior::DockRightCapsule
        {
            self.last_window_focused = false;
            self.blur_started_at = None;
            self.suppress_focus_expand_until =
                Some(Instant::now() + Duration::from_millis(suppress_ms));
            self.enter_standby_for_config(cx);
        } else {
            self.hide_panel(cx);
        }
    }

    /// Light standby reclamation (`10s` quiet capsule/tray): clears lazy `SettingsView`,
    /// parsed `HistoryPanel` preview cache, full-resolution preview images, and editor buffers
    /// while retaining warm thumbnails and the pooled hover popup window for instant re-open.
    pub(super) fn perform_light_idle_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = self.main_window_hidden
            || match &self.active_window {
                None => true,
                Some((_, view)) => view.read(cx).is_capsule_standby_for_reclaim(),
            };
        if !can_reclaim {
            return;
        }
        if !self.hover_preview_visible {
            self.scrub_pooled_hover_preview_for_standby_or_lock(cx);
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
        self.runtime.data().reclaim_storage_memory();
        self.runtime.platform.system.trim_allocator_caches();
    }

    /// Deep standby reclamation (`60s` quiet capsule/tray): destroys the hidden hover preview
    /// OS window, drops all cached GPU thumbnail textures, tears down an already-hidden `AutoHide`
    /// main window on platforms preferring unified-memory GPU release, shrinks engine caches,
    /// cleans stale drag temp files, and returns freed allocator pages to the OS.
    pub(super) fn perform_deep_idle_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = self.main_window_hidden
            || match &self.active_window {
                None => true,
                Some((_, view)) => view.read(cx).is_capsule_standby_for_reclaim(),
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

        let blur_behavior = effective_blur_behavior(&self.runtime.config().snapshot_config());
        let (on_settings, blur_exempt) = self
            .active_window
            .as_ref()
            .map(|(_, view)| {
                let ws = view.read(cx);
                (ws.is_on_settings(), ws.is_blur_exempt(cx))
            })
            .unwrap_or((false, false));
        let teardown_hidden_window =
            should_teardown_hidden_main_window_on_deep_idle(DeepIdleWindowTeardownInput {
                prefers_deep_idle_hidden_window_teardown: static_capabilities()
                    .prefers_deep_idle_hidden_window_teardown(),
                blur_behavior,
                main_window_exists: self.active_window.is_some(),
                main_window_hidden: self.main_window_hidden,
                main_window_opening: self.main_window_opening,
                on_settings,
                blur_exempt,
                has_active_modal_dialog: self.runtime.shell().has_active_modal_dialog(),
            });
        if teardown_hidden_window {
            self.teardown_hidden_main_window_for_deep_idle(cx);
        }

        self.standby_background_dirty_since = None;
        self.runtime.data().reclaim_storage_memory();
        let _ = cleanup_stale_temp_drag_pngs(Duration::from_secs(300));
    }

    /// Tears down an already-hidden `AutoHide` main window so the OS reclaims its `CAMetalLayer`
    /// drawables, `MetalAtlas`, and view hierarchy, then schedules a post-deallocation allocator
    /// trim once asynchronous native `close` / `autorelease` cleanup finishes.
    fn teardown_hidden_main_window_for_deep_idle(&mut self, cx: &mut App) {
        let (guard_cell, token) = bump_effect_gen(&self.window_bounds_gen);
        let _ = bump_effect_gen(&self.window_focus_gen);
        self.main_window_hidden = false;
        self.last_applied_topmost = None;
        if let Some((handle, _)) = self.active_window.take() {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
        self.unbind_main_window_handle();

        let weak_ctrl = self.weak_self.clone();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(DEEP_IDLE_POST_TEARDOWN_TRIM_DELAY_MS))
                .await;
            if guard_cell.get() != token {
                return;
            }
            cx.update(|_| {
                if let Some(ctrl) = weak_ctrl.upgrade() {
                    let shell = ctrl.borrow();
                    if shell.active_window.is_none() && !shell.main_window_opening {
                        shell.runtime.data().reclaim_storage_memory();
                    }
                }
            });
        })
        .detach();
    }

    /// Updates idle reclamation state after a clipboard history event without starving standby
    /// reclamation timers while the panel rests quietly in hidden or docked-capsule standby.
    pub(super) fn on_history_changed_for_idle_reclaim(&mut self, cx: &App) {
        if should_reset_idle_reclaim_on_history_change(self.is_quiet_standby_for_reclaim(cx)) {
            self.quiet_idle_since = None;
            self.standby_background_dirty_since = None;
        } else if self.idle_reclaim_tier == IdleReclaimTier::DeepReclaimed {
            self.standby_background_dirty_since
                .get_or_insert_with(Instant::now);
        }
    }

    /// Advances the two-tier quiet standby reclamation state machine (`10s` light / `60s` deep)
    /// and runs periodic incremental trims if background clipboard captures accumulate during
    /// extended deep standby.
    pub(super) fn advance_idle_reclaim_state(&mut self, now: Instant, cx: &mut App) {
        if self.is_quiet_standby_for_reclaim(cx) {
            let since = *self.quiet_idle_since.get_or_insert(now);
            let elapsed = now.duration_since(since);
            if let Some(next_tier) = next_idle_reclaim_tier(self.idle_reclaim_tier, elapsed) {
                self.idle_reclaim_tier = next_tier;
                match next_tier {
                    IdleReclaimTier::LightReclaimed => self.perform_light_idle_reclaim(cx),
                    IdleReclaimTier::DeepReclaimed => self.perform_deep_idle_reclaim(cx),
                    IdleReclaimTier::Active => {}
                }
            } else {
                let dirty_elapsed = self
                    .standby_background_dirty_since
                    .map(|dirty_since| now.duration_since(dirty_since));
                if should_run_standby_background_trim(self.idle_reclaim_tier, dirty_elapsed) {
                    self.standby_background_dirty_since = None;
                    self.runtime.data().reclaim_storage_memory();
                    self.runtime.platform.system.trim_allocator_caches();
                }
            }
        } else {
            self.quiet_idle_since = None;
            self.standby_background_dirty_since = None;
            self.idle_reclaim_tier = IdleReclaimTier::Active;
        }
    }

    pub(super) fn handle_after_paste(&mut self, cx: &mut App) {
        self.close_hover_preview(cx);
        // Stage 1: Restore OS foreground focus to the last captured external target on the UI
        // thread BEFORE hiding the resident panel so ClipboardX still holds Win32 foreground rights.
        self.runtime.paste().restore_foreground_now();
        let is_favorite = !self.main_window_hidden
            && self
                .active_window
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).is_window_pinned());
        if !is_favorite {
            self.dismiss_panel_explicitly(420, cx);
        } else {
            self.enter_pinned_bystander();
        }
        // Stage 2: Launch background foreground verification and synthetic paste injection if queued.
        self.runtime.paste().dispatch_pending_auto_paste();
    }

    /// Transitions an explicitly pinned visible panel into [`PanelFocusMode::PinnedBystander`]:
    /// disarms passive keyboard interception so 100% of keystrokes flow to the external foreground
    /// app, while re-enabling normal activating clicks if the user clicks back onto the panel.
    pub(super) fn enter_pinned_bystander(&mut self) {
        self.runtime.platform.input.disarm_passive_overlay_capture();
        self.runtime
            .platform
            .window_frame
            .set_main_window_no_activate_click(false);
        self.panel_focus_mode = PanelFocusMode::PinnedBystander;
        self.passive_anchor_target = None;
        self.last_window_focused = false;
        self.blur_started_at = None;
    }

    /// Promotes the visible history panel from [`PanelFocusMode::PassiveOverlay`] into
    /// [`PanelFocusMode::ActiveInput`], disabling passive key interception and activating the
    /// native window so OS text input and IME composition attach cleanly.
    pub(super) fn promote_to_active_input(&mut self, cx: &mut App) {
        self.promote_to_active_input_with_replay(None, cx);
    }

    /// Promotes to active input and optionally replays a printable search character captured by
    /// the passive overlay hook after OS activation, allowing native IME composition for the first
    /// search keystroke.
    fn promote_to_active_input_with_replay(
        &mut self,
        replay_search_char: Option<char>,
        cx: &mut App,
    ) {
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_interacted();
        }
        self.runtime.platform.input.disarm_passive_overlay_capture();
        self.runtime
            .platform
            .window_frame
            .set_main_window_no_activate_click(false);
        self.passive_anchor_target = None;
        if self.panel_focus_mode == PanelFocusMode::ActiveInput
            && self.last_window_focused
            && replay_search_char.is_none()
        {
            return;
        }
        self.panel_focus_mode = PanelFocusMode::ActiveInput;
        self.blur_started_at = None;
        self.awaiting_initial_focus = false;
        self.last_window_focused = true;
        self.suppress_blur_until =
            Some(Instant::now() + Duration::from_millis(ACTIVE_INPUT_PROMOTION_BLUR_SUPPRESS_MS));

        let mut is_favorite = false;
        let mut on_settings = false;
        if let Some((handle, view)) = self.active_window.as_ref().cloned() {
            let _ = handle.update(cx, |_, _, cx| {
                view.update(cx, |ws, cx| {
                    is_favorite = ws.is_window_pinned();
                    on_settings = ws.is_on_settings();
                    ws.hover_expanded_panel = false;
                    ws.is_focused = true;
                    cx.notify();
                });
            });
        }
        let keep_topmost = resolve_visible_panel_topmost(
            on_settings,
            self.runtime.shell().has_active_modal_dialog(),
            is_favorite,
        );
        self.last_applied_topmost = Some(keep_topmost);
        schedule_main_window_placement(
            &self.window_bounds_gen,
            &self.window_focus_gen,
            None,
            Some(MainWindowShowAction::Activate {
                keep_topmost,
                replay_search_char,
            }),
            cx,
        );
    }

    /// Drains any pending active-input promotion requests (triggered by pointer clicks or shortcut
    /// focus transfers into text inputs) and routes queued passive-overlay keystrokes into
    /// [`cbx_ui_history::HistoryPanel`].
    pub(super) fn drain_passive_overlay_keys(&mut self, cx: &mut App) {
        if take_active_input_promotion_request()
            && !self.main_window_hidden
            && self.is_full_panel_visible(cx)
        {
            self.promote_to_active_input(cx);
        }

        let mut pending_search_replay: Option<char> = None;
        while let Some(pev) = self.runtime.platform.input.poll_passive_overlay_key() {
            if self.main_window_hidden || !self.is_full_panel_visible(cx) {
                self.runtime.platform.input.disarm_passive_overlay_capture();
                break;
            }
            if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                sm.mark_interacted();
            }
            match pev {
                PassivePanelKeyEvent::Action(action) => {
                    if self.context_popup_window.is_some()
                        && action == ShortcutAction::HideOrClearSearch
                    {
                        self.close_external_context_menu(cx);
                        continue;
                    }
                    if action.promotes_to_active_input() {
                        self.promote_to_active_input(cx);
                    }
                    if let Some((handle, view)) = self.active_window.as_ref().cloned() {
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| {
                                if !ws.is_on_settings() {
                                    ws.history.update(cx, |h, cx| {
                                        if action == ShortcutAction::HideOrClearSearch
                                            && h.handle_escape_cascade(window, cx)
                                        {
                                            return;
                                        }
                                        if matches!(
                                            action,
                                            ShortcutAction::NextFilterTab
                                                | ShortcutAction::PrevFilterTab
                                        ) && h.is_subform_focused(window, cx)
                                        {
                                            return;
                                        }
                                        let search_empty = h.search_query.is_empty();
                                        let _ = h.dispatch_shortcut_action(
                                            action,
                                            false,
                                            search_empty,
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            });
                        });
                    }
                }
                PassivePanelKeyEvent::TypeToSearch(ch) => {
                    // Defer active-input promotion until we confirm `ch` is not a residual
                    // summon-hotkey main-key auto-repeat (`SwallowRepeat`). On platforms with a
                    // passive hook, focus the search box and replay the physical key after OS
                    // activation so native IME composition observes the first keystroke.
                    let replay_supported =
                        self.runtime.platform.input.supports_search_char_replay(ch);
                    if let Some((handle, view)) = self.active_window.as_ref().cloned() {
                        let mut accepted_search_char = false;
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| {
                                if !ws.is_on_settings() {
                                    ws.history.update(cx, |h, cx| {
                                        if replay_supported {
                                            accepted_search_char = h
                                                .focus_search_for_native_key_replay(ch, window, cx);
                                        } else {
                                            h.promote_and_type_into_search(ch, window, cx);
                                        }
                                    });
                                }
                            });
                        });
                        if accepted_search_char {
                            pending_search_replay = Some(ch);
                        }
                    }
                }
            }
        }

        let promotion_requested = take_active_input_promotion_request();
        if (pending_search_replay.is_some() || promotion_requested)
            && !self.main_window_hidden
            && self.is_full_panel_visible(cx)
        {
            self.promote_to_active_input_with_replay(pending_search_replay, cx);
        }
    }

    /// Pastes 1-based history slot `1..=9` directly into the active external application without
    /// opening the main panel; if the panel happens to be visible, dismisses it first and restores
    /// the previously focused external target before pasting.
    pub(super) fn trigger_quick_paste_slot(&mut self, slot: u8, cx: &mut App) {
        let target_override = if !self.main_window_hidden && self.is_full_panel_visible(cx) {
            let ov = cbx_domain::QuickPasteTargetOverride {
                window: self.runtime.capture().current_foreground_target(),
                app_name: self.runtime.capture().last_foreground_app_name(),
            };
            self.dismiss_panel_explicitly(0, cx);
            Some(ov)
        } else {
            None
        };
        self.runtime
            .paste()
            .execute_quick_paste_slot(slot, target_override);
    }

    pub(super) fn poll_mouse_hold_trigger(
        &mut self,
        cfg: &cbx_domain::AppConfig,
        now: Instant,
        cx: &mut App,
    ) {
        if !cfg.portable.mouse_trigger_button.is_enabled() {
            if self.mouse_hold_active {
                self.mouse_hold_active = false;
            }
            self.mouse_hold_fsm.reset();
            return;
        }

        let button_down = self
            .runtime
            .platform
            .input
            .is_mouse_trigger_button_down(cfg.portable.mouse_trigger_button);
        if !button_down && !self.mouse_hold_active {
            self.mouse_hold_fsm.reset();
            return;
        }

        let other_or_panel_active = self.is_full_panel_visible(cx)
            || self.tray_menu_window.is_some()
            || self.runtime.platform.input.is_left_mouse_button_down();
        let cursor_pos = if button_down {
            self.runtime.platform.display.cursor_screen_pos()
        } else {
            None
        };
        let scale = if button_down {
            self.estimated_target_scale(
                self.runtime.platform.display.cursor_monitor_work_area(),
                cx,
            )
        } else {
            1.0
        };
        let now_ms = now
            .saturating_duration_since(self.mouse_hold_epoch)
            .as_millis() as u64;

        match self.mouse_hold_fsm.tick(
            button_down,
            other_or_panel_active,
            cursor_pos,
            now_ms,
            cfg.portable.mouse_hold_threshold_ms,
            scale,
        ) {
            MouseHoldOutcome::Idle => {
                self.mouse_hold_active = false;
            }
            MouseHoldOutcome::Holding => {
                self.mouse_hold_active = true;
                self.quiet_idle_since = None;
            }
            MouseHoldOutcome::SummonAtCursor { cursor_x, cursor_y } => {
                self.mouse_hold_active = false;
                self.summon_panel_at_cursor((cursor_x, cursor_y), cx);
            }
        }
    }

    pub(super) fn poll_tray_menu_focus(&mut self, cx: &mut App) {
        let Some((handle, opened_at)) = self.tray_menu_window else {
            return;
        };
        let any_mouse_down = self.runtime.platform.input.is_any_mouse_button_down();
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
            self.unbind_tray_menu_handle();
            return;
        }
        let platform = &self.runtime.platform;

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
        if self.poll_popup_overlay_guards(cx) {
            return;
        }

        let os_fg = self
            .runtime
            .platform
            .window_focus
            .is_own_process_foreground();

        if !os_fg {
            self.runtime.capture().remember_foreground_window();
        }
        if self.main_window_hidden {
            return;
        }

        let Some((handle, view)) = self.active_window.as_ref().cloned() else {
            return;
        };

        let now = Instant::now();
        let cfg = self.runtime.config().snapshot_config();

        let (
            ws_stage,
            ws_pointer_over,
            ws_hover_entered,
            ws_hover_left,
            ws_hover_expanded,
            ws_closing_to_idle,
            on_settings,
            window_pinned,
            ws_transient_exempt,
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
                ws.is_effectively_window_pinned(cx),
                ws.is_transient_hold_exempt(cx),
            )
        };

        let in_capsule = ws_stage == FloatingStage::MiniCapsuleIdle;
        let context_popup_present =
            self.context_popup_window.is_some() || self.context_popup_opening;
        let over_preview = self.is_pointer_over_hover_preview(cx);
        let over_context = context_popup_present
            && (self
                .runtime
                .platform
                .window_focus
                .is_cursor_over_tray_menu()
                .unwrap_or(false)
                || self.context_hover_tracker.is_cursor_over_menu_or_bridge(
                    self.runtime.platform.display.cursor_screen_pos(),
                    24.0,
                ));
        let cursor_over_main = self
            .runtime
            .platform
            .window_focus
            .is_cursor_over_main_window();
        let cursor_over_opt =
            merge_panel_cursor_coverage(cursor_over_main, over_preview, over_context);
        let hover_state_changed = cursor_over_opt.is_some_and(|over| over != ws_pointer_over);
        let capsule_timer_pending = (in_capsule && ws_pointer_over && ws_hover_entered.is_some())
            || (ws_stage == FloatingStage::FullPanel
                && ws_hover_expanded
                && !window_pinned
                && !ws_pointer_over
                && ws_hover_left.is_some());

        let has_modal = self.runtime.shell().has_active_modal_dialog();
        let user_resizing = crate::is_main_window_user_resizing();
        if user_resizing {
            self.blur_started_at = None;
        }
        let blur_exempt =
            on_settings || window_pinned || has_modal || context_popup_present || user_resizing;
        self.sync_polled_topmost(on_settings, has_modal, window_pinned, cx);

        let frame = PanelPollFrame {
            handle,
            view: view.clone(),
            now,
        };
        let Some(outcome) = self.poll_active_window_focus(
            &frame,
            ActiveWindowPollWindow {
                os_fg,
                hover_state_changed,
                capsule_timer_pending,
                cursor_over_opt,
                context_popup_present,
                ws_transient_exempt,
                blur_exempt,
            },
            cx,
        ) else {
            return;
        };
        let now_focused = outcome.now_focused;
        let left_window = outcome.left_window;
        let ws_transient_exempt = outcome.ws_transient_exempt;
        let blur_exempt = outcome.blur_exempt;

        let any_mouse_down = self.runtime.platform.input.is_any_mouse_button_down();
        let mouse_just_pressed = self.poll_pointer_focus_interaction(
            &frame,
            PointerPollRequest {
                left_window,
                in_capsule,
                os_fg,
                over_preview,
                cursor_over_main,
                cursor_over_opt,
                context_popup_present,
                any_mouse_down,
            },
            cx,
        );

        let resize_armed = crate::is_main_window_user_resizing();
        let clicked_outside =
            !resize_armed && cursor_over_opt == Some(false) && !over_preview && mouse_just_pressed;
        let anchors = self.compute_poll_anchor_signals(now, now_focused);

        if should_dismiss_transient_popovers_on_poll(TransientPopoverPollInput {
            in_capsule,
            closing_to_idle: ws_closing_to_idle,
            hover_expanded: ws_hover_expanded,
            focus_mode: self.panel_focus_mode,
            passive_hook_supported: anchors.passive_hook_supported,
            now_focused,
            last_window_focused: self.last_window_focused,
            in_open_blur_suppress_window: anchors.in_open_blur_suppress_window,
            clicked_outside,
            has_anchor_target: anchors.has_anchor_target,
            anchor_still_foreground: anchors.anchor_still_foreground,
            anchor_switch_grace_elapsed: anchors.anchor_switch_grace_elapsed,
        }) {
            let _ = handle.update(cx, |_, _, cx| {
                view.update(cx, |ws, cx| {
                    ws.dismiss_transient_popovers(cx);
                });
            });
        }

        self.commit_pending_window_dimensions(handle, &view, any_mouse_down, cx);

        if !in_capsule && on_settings && self.panel_focus_mode == PanelFocusMode::PassiveOverlay {
            self.promote_to_active_input(cx);
        }

        if now_focused {
            self.apply_focused_panel_poll(&frame, ws_hover_expanded, in_capsule, cx);
        } else {
            self.apply_unfocused_panel_poll(
                &frame,
                UnfocusedPollFlags {
                    cfg,
                    in_capsule,
                    closing_to_idle: ws_closing_to_idle,
                    hover_expanded: ws_hover_expanded,
                    window_pinned,
                    blur_exempt,
                    ws_transient_exempt,
                    context_popup_present,
                    resize_armed,
                    on_settings,
                    in_open_blur_suppress_window: anchors.in_open_blur_suppress_window,
                    clicked_outside,
                    anchor_switch_grace_elapsed: anchors.anchor_switch_grace_elapsed,
                    has_anchor_target: anchors.has_anchor_target,
                    anchor_still_foreground: anchors.anchor_still_foreground,
                },
                cx,
            );
        }
    }

    /// Applies passive-overlay and unfocused dismissal decisions when the panel lacks OS focus.
    pub(super) fn apply_unfocused_panel_poll(
        &mut self,
        frame: &PanelPollFrame,
        flags: UnfocusedPollFlags,
        cx: &mut App,
    ) {
        let now = frame.now;
        let cfg = flags.cfg.as_ref();
        let passive_hook_supported = static_capabilities().supports_passive_overlay_key_hook();
        if self.panel_focus_mode == PanelFocusMode::PassiveOverlay
            && !flags.in_capsule
            && passive_hook_supported
        {
            self.runtime
                .platform
                .window_frame
                .set_main_window_no_activate_click(true);
            let outside_click_grace_elapsed = self.panel_opened_at.is_none_or(|opened| {
                now.duration_since(opened)
                    >= Duration::from_millis(PASSIVE_OVERLAY_OUTSIDE_CLICK_GRACE_MS)
            });
            let transient_blur_exempt = flags.ws_transient_exempt
                || flags.context_popup_present
                || flags.resize_armed
                || is_blind_dragging()
                || is_hotkey_held();
            match evaluate_passive_overlay_poll(PassiveOverlayPollInput {
                in_capsule: flags.in_capsule,
                closing_to_idle: flags.closing_to_idle,
                hover_expanded: flags.hover_expanded,
                window_pinned: flags.window_pinned,
                transient_blur_exempt,
                on_settings: flags.on_settings,
                in_open_blur_suppress_window: flags.in_open_blur_suppress_window,
                clicked_outside: flags.clicked_outside,
                outside_click_grace_elapsed,
                has_anchor_target: flags.has_anchor_target,
                anchor_still_foreground: flags.anchor_still_foreground,
                anchor_switch_grace_elapsed: flags.anchor_switch_grace_elapsed,
            }) {
                PassiveOverlayPollDecision::KeepPassiveHooked => {}
                PassiveOverlayPollDecision::YieldPinnedToBystander => {
                    self.enter_pinned_bystander();
                }
                PassiveOverlayPollDecision::DismissToStandby => {
                    self.runtime.platform.input.disarm_passive_overlay_capture();
                    self.passive_anchor_target = None;
                    if effective_blur_behavior(cfg) == WindowBlurBehavior::DockRightCapsule {
                        self.enter_standby_for_config(cx);
                    } else {
                        self.hide_panel(cx);
                    }
                }
            }
            return;
        }

        self.runtime
            .platform
            .window_frame
            .set_main_window_no_activate_click(!flags.in_capsule && flags.hover_expanded);

        let outside_click_grace_elapsed = self.panel_opened_at.is_none_or(|opened| {
            now.duration_since(opened) >= Duration::from_millis(FOREGROUND_LOCK_CLICK_GRACE_MS)
        });
        let blur_debounce_elapsed = self.blur_started_at.is_some_and(|since| {
            now.duration_since(since) >= Duration::from_millis(BLUR_DEBOUNCE_MS)
        });

        match evaluate_unfocused_panel_dismiss(UnfocusedPanelDismissInput {
            in_capsule: flags.in_capsule,
            closing_to_idle: flags.closing_to_idle,
            hover_expanded: flags.hover_expanded,
            blur_exempt: flags.blur_exempt,
            on_settings: flags.on_settings,
            in_open_blur_suppress_window: flags.in_open_blur_suppress_window,
            last_window_focused: self.last_window_focused,
            blur_debounce_elapsed,
            clicked_outside: flags.clicked_outside,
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
                if effective_blur_behavior(cfg) == WindowBlurBehavior::DockRightCapsule {
                    self.enter_standby_for_config(cx);
                } else {
                    self.hide_panel(cx);
                }
            }
        }
    }
}
