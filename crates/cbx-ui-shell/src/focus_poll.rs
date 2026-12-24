//! Focus and docking poll stages extracted from [`ShellController::poll_focus_and_docking`]:
//! popup guards, active-window focus probing, passive anchor signals, deferred dimension
//! persistence, pointer/topmost sync, and focused panel transitions.

use std::sync::Arc;
use std::time::{Duration, Instant};

use cbx_domain::AppConfig;
use cbx_shell_fsm::{
    PASSIVE_OVERLAY_ANCHOR_SWITCH_GRACE_MS, PanelFocusMode, merge_panel_cursor_coverage,
    resolve_visible_panel_topmost, should_promote_hover_expanded_to_focused,
    should_restore_main_focus_from_hover_preview,
};
use cbx_ui_primitives::is_blind_dragging;
use gpui_kit::{AnyWindowHandle, App, Entity};

use crate::effect_executor::schedule_hover_popup_restore_main_focus;
use crate::{AppWorkspaceView, ShellController};
use cbx_ui_core::platform_bridge::{
    needs_window_active_poll, resolve_panel_focus, should_poll_hover_preview_activation,
    static_capabilities,
};

/// Active window handle, view, and tick timestamp driving one focus poll pass.
pub(super) struct PanelPollFrame {
    pub(super) handle: AnyWindowHandle,
    pub(super) view: Entity<AppWorkspaceView>,
    pub(super) now: Instant,
}

/// Inputs for resolving OS/window focus and capsule-hover ticking during a poll pass.
pub(super) struct ActiveWindowPollWindow {
    pub(super) os_fg: bool,
    pub(super) hover_state_changed: bool,
    pub(super) capsule_timer_pending: bool,
    pub(super) cursor_over_opt: Option<bool>,
    pub(super) context_popup_present: bool,
    pub(super) ws_transient_exempt: bool,
    pub(super) blur_exempt: bool,
}

/// Focus resolution result plus state mutated by the active-window update closure.
pub(super) struct ActiveWindowPollOutcome {
    pub(super) now_focused: bool,
    pub(super) left_window: bool,
    pub(super) ws_transient_exempt: bool,
    pub(super) blur_exempt: bool,
}

/// Passive-overlay anchor and blur suppression signals computed for a poll tick.
pub(super) struct PollAnchorSignals {
    pub(super) in_open_blur_suppress_window: bool,
    pub(super) passive_hook_supported: bool,
    pub(super) anchor_switch_grace_elapsed: bool,
    pub(super) has_anchor_target: bool,
    pub(super) anchor_still_foreground: bool,
}

/// Pointer, hover-preview, and ownership facts for one focus poll tick.
pub(super) struct PointerPollRequest {
    pub(super) left_window: bool,
    pub(super) in_capsule: bool,
    pub(super) os_fg: bool,
    pub(super) over_preview: bool,
    pub(super) cursor_over_main: Option<bool>,
    pub(super) cursor_over_opt: Option<bool>,
    pub(super) context_popup_present: bool,
    pub(super) any_mouse_down: bool,
}

/// Snapshot of panel state consumed by the unfocused dismissal decisions.
pub(super) struct UnfocusedPollFlags {
    pub(super) cfg: Arc<AppConfig>,
    pub(super) in_capsule: bool,
    pub(super) closing_to_idle: bool,
    pub(super) hover_expanded: bool,
    pub(super) window_pinned: bool,
    pub(super) blur_exempt: bool,
    pub(super) ws_transient_exempt: bool,
    pub(super) context_popup_present: bool,
    pub(super) resize_armed: bool,
    pub(super) on_settings: bool,
    pub(super) in_open_blur_suppress_window: bool,
    pub(super) clicked_outside: bool,
    pub(super) anchor_switch_grace_elapsed: bool,
    pub(super) has_anchor_target: bool,
    pub(super) anchor_still_foreground: bool,
}

impl ShellController {
    /// Handles early-return guards for tray/loupe popups, hover-expanded context popups, and
    /// blind drag completion. Returns `true` when focus polling must stop for this tick.
    pub(super) fn poll_popup_overlay_guards(&mut self, cx: &mut App) -> bool {
        if self.tray_menu_window.is_some()
            || self.color_loupe_window.is_some()
            || self.color_loupe_opening
        {
            return true;
        }
        if self.context_popup_window.is_some() || self.context_popup_opening {
            let hover_expanded = !self.main_window_hidden
                && self
                    .active_window
                    .as_ref()
                    .is_some_and(|(_, view)| view.read(cx).hover_expanded_panel);
            if !hover_expanded || self.context_popup_opening {
                return true;
            }
            if let Some((handle, view)) = self.active_window.as_ref().cloned() {
                let now = Instant::now();
                let just_opened = self.context_popup_window.is_some_and(|(_, opened_at)| {
                    opened_at.elapsed()
                        < Duration::from_millis(cbx_shell_fsm::TRAY_MENU_FOCUS_BLUR_GRACE_MS)
                });
                let cursor_pos = self.runtime.platform.display.cursor_screen_pos();
                let over_preview = self.is_pointer_over_hover_preview(cx);
                let over_context = just_opened
                    || self
                        .runtime
                        .platform
                        .window_focus
                        .is_cursor_over_tray_menu()
                        .unwrap_or(false)
                    || self
                        .context_hover_tracker
                        .is_cursor_over_menu_or_bridge(cursor_pos, 24.0);
                let cursor_over_any = merge_panel_cursor_coverage(
                    self.runtime
                        .platform
                        .window_focus
                        .is_cursor_over_main_window(),
                    over_preview,
                    over_context,
                );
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
            return true;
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
                return true;
            }
        }
        false
    }

    /// Polls main/preview/context window activation and capsule hover ticking, returning `None`
    /// after tearing down a stale active window handle.
    pub(super) fn poll_active_window_focus(
        &mut self,
        frame: &PanelPollFrame,
        facts: ActiveWindowPollWindow,
        cx: &mut App,
    ) -> Option<ActiveWindowPollOutcome> {
        let mut main_active = false;
        let mut left_window = false;
        let mut ws_transient_exempt = facts.ws_transient_exempt;
        let mut blur_exempt = facts.blur_exempt;
        let need_window_update = needs_window_active_poll(
            facts.hover_state_changed,
            facts.capsule_timer_pending,
            facts.os_fg,
        );
        if need_window_update {
            let ok = frame
                .handle
                .update(cx, |_, window, cx| {
                    main_active = window.is_window_active();
                    let ws_ref = frame.view.read(cx);
                    ws_transient_exempt = ws_ref.is_transient_hold_exempt(cx);
                    blur_exempt = ws_ref.is_blur_exempt(cx) || facts.context_popup_present;
                    if facts.hover_state_changed || facts.capsule_timer_pending {
                        frame.view.update(cx, |ws, cx| {
                            left_window =
                                ws.tick_capsule_hover(frame.now, facts.cursor_over_opt, window, cx);
                        });
                    }
                })
                .is_ok();
            if !ok {
                self.active_window = None;
                self.main_window_hidden = false;
                self.unbind_main_window_handle();
                if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                    sm.mark_hidden();
                }
                self.close_hover_preview(cx);
                return None;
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
        let mut context_active = self.context_popup_opening;
        if !context_active && let Some((ctx_handle, _)) = self.context_popup_window {
            let _ = ctx_handle.update(cx, |_, window, _| {
                context_active = window.is_window_active();
            });
        }
        Some(ActiveWindowPollOutcome {
            now_focused: resolve_panel_focus(
                facts.os_fg,
                main_active,
                preview_active || context_active,
            ),
            left_window,
            ws_transient_exempt,
            blur_exempt,
        })
    }

    /// Syncs main-window topmost ownership with the current visibility and modal policy.
    pub(super) fn sync_polled_topmost(
        &mut self,
        on_settings: bool,
        has_modal: bool,
        window_pinned: bool,
        cx: &mut App,
    ) {
        let desired_topmost = resolve_visible_panel_topmost(on_settings, has_modal, window_pinned);
        if self.last_applied_topmost != Some(desired_topmost) {
            self.last_applied_topmost = Some(desired_topmost);
            let plat_top = self.runtime.platform.clone();
            cx.spawn(async move |_| {
                plat_top
                    .window_frame
                    .set_main_window_topmost(desired_topmost);
            })
            .detach();
        }
    }

    /// Tracks pointer press edges, hover-preview leave timers, and focus restoration.
    pub(super) fn poll_pointer_focus_interaction(
        &mut self,
        frame: &PanelPollFrame,
        req: PointerPollRequest,
        cx: &mut App,
    ) -> bool {
        if req.left_window && self.hover_preview_visible && !req.over_preview {
            self.hover_preview_keyboard_pinned = false;
            self.hover_preview_leave_at.get_or_insert(frame.now);
        }
        let mouse_just_pressed = req.any_mouse_down && !self.last_any_mouse_down;
        self.last_any_mouse_down = req.any_mouse_down;
        if !req.in_capsule
            && mouse_just_pressed
            && req.cursor_over_opt == Some(true)
            && let Ok(mut sm) = self.runtime.trigger_sm.lock()
        {
            sm.mark_interacted();
        }
        if should_restore_main_focus_from_hover_preview(
            req.in_capsule,
            req.os_fg,
            self.hover_preview_visible,
            req.over_preview,
            req.context_popup_present,
            req.any_mouse_down,
            req.cursor_over_main,
        ) {
            schedule_hover_popup_restore_main_focus(&self.hover_op_gen, cx);
        }
        mouse_just_pressed
    }

    /// Computes passive-overlay anchor, grace-timer, and blur-suppression signals for this tick.
    pub(super) fn compute_poll_anchor_signals(
        &self,
        now: Instant,
        now_focused: bool,
    ) -> PollAnchorSignals {
        let in_open_blur_suppress_window =
            self.suppress_blur_until.is_some_and(|until| now < until);
        let passive_hook_supported = static_capabilities().supports_passive_overlay_key_hook();
        let anchor_switch_grace_elapsed = self.panel_opened_at.is_none_or(|opened| {
            now.duration_since(opened)
                >= Duration::from_millis(PASSIVE_OVERLAY_ANCHOR_SWITCH_GRACE_MS)
        });
        let (has_anchor_target, anchor_still_foreground) = match self.passive_anchor_target {
            Some(tok)
                if !now_focused
                    && self.panel_focus_mode == PanelFocusMode::PassiveOverlay
                    && passive_hook_supported =>
            {
                (
                    true,
                    self.runtime
                        .platform
                        .window_focus
                        .is_anchor_context_foreground(tok),
                )
            }
            Some(_) => (true, true),
            None => (false, true),
        };
        PollAnchorSignals {
            in_open_blur_suppress_window,
            passive_hook_supported,
            anchor_switch_grace_elapsed,
            has_anchor_target,
            anchor_still_foreground,
        }
    }

    /// Commits an armed user resize and persists any pending panel height/width changes.
    pub(super) fn commit_pending_window_dimensions(
        &mut self,
        handle: AnyWindowHandle,
        view: &Entity<AppWorkspaceView>,
        any_mouse_down: bool,
        cx: &mut App,
    ) {
        if !any_mouse_down
            && !cbx_platform_shared::global_window_chrome().is_main_os_size_move_active()
        {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    ws.commit_user_resize_if_armed(window, cx);
                });
            });
            let pending_h = view.update(cx, |ws, _| ws.take_pending_height_persist());
            if let Some(h) = pending_h {
                self.runtime.config().persist_window_height(Some(h));
            }
            let pending_w = view.update(cx, |ws, _| ws.take_pending_width_persist());
            if let Some((is_slim, w)) = pending_w {
                self.runtime.config().persist_window_width(is_slim, Some(w));
            }
        }
    }

    /// Applies focus/expand transitions when the panel window owns OS focus.
    pub(super) fn apply_focused_panel_poll(
        &mut self,
        frame: &PanelPollFrame,
        ws_hover_expanded: bool,
        in_capsule: bool,
        cx: &mut App,
    ) {
        let now = frame.now;
        self.blur_started_at = None;
        self.awaiting_initial_focus = false;
        if ws_hover_expanded && !in_capsule {
            let mut should_promote = false;
            let _ = frame.handle.update(cx, |_, window, cx| {
                frame.view.update(cx, |ws, cx| {
                    if should_promote_hover_expanded_to_focused(
                        ws.hover_expand_lock_state(window, cx),
                    ) {
                        should_promote = true;
                        let allow_expand = self
                            .suppress_focus_expand_until
                            .is_none_or(|until| now >= until);
                        ws.restore_full_panel(allow_expand, false, window, cx);
                    }
                });
            });
            if should_promote {
                self.promote_to_active_input(cx);
            } else {
                self.runtime
                    .platform
                    .window_frame
                    .set_main_window_no_activate_click(true);
                self.last_window_focused = true;
            }
        } else {
            if self.panel_focus_mode == PanelFocusMode::PinnedBystander {
                self.panel_focus_mode = PanelFocusMode::ActiveInput;
            }
            if !self.last_window_focused {
                self.last_window_focused = true;
                let allow_expand = !in_capsule
                    && self
                        .suppress_focus_expand_until
                        .is_none_or(|until| now >= until);
                let _ = frame.handle.update(cx, |_, window, cx| {
                    frame.view.update(cx, |ws, cx| {
                        ws.restore_full_panel(allow_expand, false, window, cx);
                    });
                });
            }
        }
    }
}
