//! Top-level window shell coordinator (`ShellController`) orchestrating the resident
//! floating panel, docked mini-capsule standby, pooled hover preview popup, custom GPUI
//! tray menu, desktop pin stickers, dual-mode global hotkeys, and two-tier standby reclamation.

pub mod capsule;
mod capsule_morph;
pub mod color_loupe;
pub mod context_popup;
mod effect_executor;
mod focus_controller;
pub mod hover_preview;
mod layout_transition;
pub mod pin_sticker;
mod popup_coordinator;
mod sticker_view;
pub mod tray_menu;
pub mod workspace_view;

pub use crate::platform_bridge::window_shadow_margin;
pub use workspace_view::AppWorkspaceView;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cbx_model::{
    AppWindowRole, ForegroundWindowToken, HotkeyEventKind, LayoutSpec, SettingsTab,
    WindowBlurBehavior, WindowPopupPosition,
};
use cbx_platform::TriggerOutcome;
use cbx_shell_fsm::{
    DOCK_MARGIN_LOGICAL, ExternalContextHoverTracker, HoverAimTracker, IdleReclaimTier,
    MouseHoldOutcome, MouseHoldTriggerFsm, PopupPositionInput, SearchFocusTrigger, TrayRetryState,
    clamp_height_to_work_area, compute_popup_visual_origin, estimate_display_scale_factor,
    next_idle_reclaim_tier,
};
use cbx_ui_primitives::{
    MotionSpec, arm_hotkey_hold, is_blind_dragging, is_hotkey_held, poll_hotkey_physical_release,
    reset_window_input_arbiter,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Entity, WindowBounds, WindowKind, WindowOptions, px, size,
};

use crate::history::{HoverPreviewRequest, HoverPreviewTarget, PanelRequest};
use crate::image_registry::release_gpu_image;
use crate::platform_bridge::{
    apply_borderless_window_chrome, is_panel_initially_focused, resolve_window_role_app_id,
    restore_borderless_window_decorations,
};
use crate::runtime::{AppRuntime, UiEvent};
use crate::shell::capsule::CAPSULE_IDLE_WIDTH;
use crate::shell::effect_executor::{
    MainWindowShowAction, bump_effect_gen, compute_initial_popup_window_bounds,
    schedule_main_window_hide, schedule_main_window_placement, sync_native_shadow_region,
};
use crate::shell::focus_controller::capture_caret_context;
use crate::shell::hover_preview::HoverPreviewPopupView;
use crate::shell::pin_sticker::PinStickerView;
use crate::shell::tray_menu::TrayMenuCommand;

/// Armed exclusively while the user is dragging one of the 8 border/corner resize handles so
/// programmatic stage transitions never overwrite persisted custom panel dimensions.
pub(super) static USER_RESIZE_ARMED: AtomicBool = AtomicBool::new(false);

pub(super) const CAPSULE_DOCK_MARGIN_LOGICAL: f32 = 10.0;
pub(super) const CAPSULE_SNAP_THRESHOLD_LOGICAL: f32 = 42.0;
pub(super) const CAPSULE_OVERHANG_ALLOWANCE_LOGICAL: f32 = 16.0;
pub(super) const CAPSULE_IDLE_RADIUS: f32 = CAPSULE_IDLE_WIDTH * 0.5;
pub(super) const HOVER_OPEN_DEBOUNCE_MS: u64 = MotionSpec::IMAGE_HOVER_DELAY_MS;
pub(super) const HOVER_SCRUB_COALESCE_MS: u64 = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsOpenTarget {
    Default,
    Tab(SettingsTab),
    ReleaseNotesExpanded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ActivePage {
    History,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FloatingStage {
    FullPanel,
    MiniCapsuleIdle,
}

pub(super) enum ShellAction {
    Panel(PanelRequest),
    CapsuleExpandFull,
    WakeStandby,
    ContextPopupAction(crate::history::ContextMenuAction),
    ContextPopupDismissed,
    ColorLoupeFinished(crate::shell::color_loupe::ColorLoupeOutcome),
}

/// Coordinates the single resident borderless floating window, custom shadow hit-test passthrough,
/// docked capsule hover/expand lifecycle, non-activating pooled smart hover preview popup,
/// custom GPUI tray context menu, dual-mode hotkeys, and progressive standby reclamation.
pub struct ShellController {
    pub(super) weak_self: Weak<RefCell<Self>>,
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) active_window: Option<(AnyWindowHandle, Entity<AppWorkspaceView>)>,
    pub(super) main_window_hidden: bool,
    pub(super) main_window_opening: bool,
    pub(super) pending_open_settings: Option<SettingsOpenTarget>,
    pub(super) pending_open_standby: bool,
    pub(super) tray_menu_window: Option<(AnyWindowHandle, Instant)>,
    pub(super) tray_menu_opening: bool,
    pub(super) tray_menu_gen: Rc<Cell<u64>>,
    pub(super) context_popup_window: Option<(AnyWindowHandle, Instant)>,
    pub(super) context_popup_opening: bool,
    pub(super) context_popup_non_activating: bool,
    pub(super) context_popup_gen: Rc<Cell<u64>>,
    pub(super) context_hover_tracker: ExternalContextHoverTracker,
    pub(super) context_hovered_preview_req: Option<HoverPreviewRequest>,
    pub(super) color_loupe_window: Option<AnyWindowHandle>,
    pub(super) color_loupe_opening: bool,
    pub(super) color_loupe_gen: Rc<Cell<u64>>,
    pub(super) hover_preview_window: Option<(AnyWindowHandle, Entity<HoverPreviewPopupView>)>,
    pub(super) hover_preview_opening: bool,
    pub(super) hover_preview_visible: bool,
    pub(super) hover_preview_active_target: Option<HoverPreviewTarget>,
    pub(super) hover_preview_last_req: Option<HoverPreviewRequest>,
    pub(super) hover_preview_last_shown_at: Option<Instant>,
    pub(super) hover_preview_pending: Option<(HoverPreviewRequest, Instant)>,
    pub(super) hover_preview_aim_deferred: bool,
    pub(super) hover_preview_leave_at: Option<Instant>,
    pub(super) hover_preview_keyboard_pinned: bool,
    pub(super) hover_aim: HoverAimTracker,
    action_rx: mpsc::Receiver<ShellAction>,
    action_tx: mpsc::Sender<ShellAction>,
    tray_menu_rx: mpsc::Receiver<TrayMenuCommand>,
    pub(super) tray_menu_tx: mpsc::Sender<TrayMenuCommand>,
    pub(super) pin_stickers: Vec<(u64, AnyWindowHandle, Entity<PinStickerView>)>,
    pub(super) pin_sticker_seq: u64,
    pin_close_rx: mpsc::Receiver<u64>,
    pub(super) pin_close_tx: mpsc::Sender<u64>,
    pub(super) wake_drain: Rc<dyn Fn()>,
    pub(super) last_window_focused: bool,
    pub(super) last_any_mouse_down: bool,
    pub(super) awaiting_initial_focus: bool,
    pub(super) non_activating_target: Option<ForegroundWindowToken>,
    pub(super) panel_opened_at: Option<Instant>,
    pub(super) blur_started_at: Option<Instant>,
    pub(super) suppress_focus_expand_until: Option<Instant>,
    pub(super) suppress_blur_until: Option<Instant>,
    pub(super) quiet_idle_since: Option<Instant>,
    pub(super) idle_reclaim_tier: IdleReclaimTier,
    startup_trim_at: Option<Instant>,
    pub(super) tray_retry: TrayRetryState,
    pub(super) last_tray_ignore_next_armed: bool,
    pub(super) capsule_hidden_for_fullscreen: bool,
    pub(super) last_fullscreen_check_at: Option<Instant>,
    window_placement_gen: Rc<Cell<u64>>,
    pub(super) hover_op_gen: Rc<Cell<u64>>,
    pub(super) mouse_hold_fsm: MouseHoldTriggerFsm,
    mouse_hold_epoch: Instant,
    pub(super) mouse_hold_active: bool,
}

impl ShellController {
    /// Launches the background adaptive event pump and opens the initial floating panel
    /// (or parks quietly in capsule/tray standby when `--minimized` is requested at OS login).
    pub fn start(runtime: Rc<AppRuntime>, start_minimized: bool, cx: &mut App) {
        let (action_tx, action_rx) = mpsc::channel();
        let (tray_menu_tx, tray_menu_rx) = mpsc::channel();
        let (pin_close_tx, pin_close_rx) = mpsc::channel();
        let runtime_for_wake = Rc::clone(&runtime);
        let controller = Rc::new(RefCell::new(Self {
            weak_self: Weak::new(),
            runtime,
            active_window: None,
            main_window_hidden: false,
            main_window_opening: false,
            pending_open_settings: None,
            pending_open_standby: false,
            tray_menu_window: None,
            tray_menu_opening: false,
            tray_menu_gen: Rc::new(Cell::new(0)),
            context_popup_window: None,
            context_popup_opening: false,
            context_popup_non_activating: false,
            context_popup_gen: Rc::new(Cell::new(0)),
            context_hover_tracker: ExternalContextHoverTracker::new(),
            context_hovered_preview_req: None,
            color_loupe_window: None,
            color_loupe_opening: false,
            color_loupe_gen: Rc::new(Cell::new(0)),
            hover_preview_window: None,
            hover_preview_opening: false,
            hover_preview_visible: false,
            hover_preview_active_target: None,
            hover_preview_last_req: None,
            hover_preview_last_shown_at: None,
            hover_preview_pending: None,
            hover_preview_aim_deferred: false,
            hover_preview_leave_at: None,
            hover_preview_keyboard_pinned: false,
            hover_aim: HoverAimTracker::new(),
            action_rx,
            action_tx,
            tray_menu_rx,
            tray_menu_tx,
            pin_stickers: Vec::new(),
            pin_sticker_seq: 0,
            pin_close_rx,
            pin_close_tx,
            wake_drain: Rc::new(|| {}),
            last_window_focused: false,
            last_any_mouse_down: false,
            awaiting_initial_focus: false,
            non_activating_target: None,
            panel_opened_at: None,
            blur_started_at: None,
            suppress_focus_expand_until: None,
            suppress_blur_until: Some(Instant::now() + Duration::from_millis(400)),
            quiet_idle_since: None,
            idle_reclaim_tier: IdleReclaimTier::Active,
            startup_trim_at: Some(Instant::now() + Duration::from_millis(450)),
            tray_retry: TrayRetryState::new(),
            last_tray_ignore_next_armed: false,
            capsule_hidden_for_fullscreen: false,
            last_fullscreen_check_at: None,
            window_placement_gen: Rc::new(Cell::new(0)),
            hover_op_gen: Rc::new(Cell::new(0)),
            mouse_hold_fsm: MouseHoldTriggerFsm::new(),
            mouse_hold_epoch: Instant::now(),
            mouse_hold_active: false,
        }));
        controller.borrow_mut().weak_self = Rc::downgrade(&controller);

        let async_app = cx.to_async();
        let wake_ctrl = Rc::clone(&controller);
        let wake_pending = Rc::new(Cell::new(false));
        let wake_drain: Rc<dyn Fn()> = Rc::new(move || {
            if wake_pending.replace(true) {
                return;
            }
            let ctrl = Rc::clone(&wake_ctrl);
            let flag = Rc::clone(&wake_pending);
            async_app
                .spawn(async move |cx| {
                    flag.set(false);
                    cx.update(|cx| {
                        ctrl.borrow_mut().drain_pending_actions(cx);
                    });
                })
                .detach();
        });
        controller.borrow_mut().wake_drain = wake_drain;

        let bg_wake_tx = controller.borrow().action_tx.clone();
        runtime_for_wake.set_ui_wakeup(Arc::new(move || {
            let _ = bg_wake_tx.send(ShellAction::WakeStandby);
        }));
        controller.borrow_mut().weak_self = Rc::downgrade(&controller);

        if start_minimized {
            let blur_mode = controller.borrow().runtime.snapshot_config().blur_behavior;
            if blur_mode == WindowBlurBehavior::DockRightCapsule {
                controller.borrow_mut().park_initial_capsule_standby(cx);
            }
        } else {
            controller.borrow_mut().show_panel(cx);
        }

        let pump_ctrl = Rc::clone(&controller);
        cx.spawn(async move |cx| {
            loop {
                let interval = cx.update(|cx| pump_ctrl.borrow().recommended_poll_interval(cx));
                cx.background_executor().timer(interval).await;

                cx.update(|cx| {
                    pump_ctrl.borrow_mut().tick(cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn is_full_panel_visible(&self, cx: &App) -> bool {
        !self.main_window_hidden
            && self
                .active_window
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).stage == FloatingStage::FullPanel)
    }

    pub(super) fn estimated_target_scale(
        &self,
        work_area: Option<(i32, i32, i32, i32)>,
        cx: &App,
    ) -> f32 {
        let Some(work) = work_area else {
            return 1.0;
        };
        let probe_x = work.0.saturating_add(work.2.saturating_sub(work.0) / 2);
        let probe_y = work.1.saturating_add(work.3.saturating_sub(work.1) / 2);
        if let Some(hw_scale) = self
            .runtime
            .platform
            .display
            .monitor_scale_factor_at(probe_x, probe_y)
        {
            return hw_scale;
        }
        let logical_size = cx.primary_display().map(|d| {
            let b = d.bounds();
            (f32::from(b.size.width), f32::from(b.size.height))
        });
        estimate_display_scale_factor(work, logical_size)
    }

    fn ensure_window(
        &mut self,
        settings_target: Option<SettingsOpenTarget>,
        cursor_summon_override: Option<(i32, i32)>,
        cx: &mut App,
    ) {
        let open_settings_immediately = settings_target.is_some();
        self.runtime.remember_foreground_window();
        self.capsule_hidden_for_fullscreen = false;
        self.quiet_idle_since = None;
        self.idle_reclaim_tier = IdleReclaimTier::Active;
        self.close_hover_preview(cx);
        self.close_tray_menu(cx);
        self.close_external_context_menu(cx);
        self.suppress_blur_until = Some(Instant::now() + Duration::from_millis(380));
        self.blur_started_at = None;

        let cfg = self.runtime.snapshot_config();
        let effective_popup_mode = if cursor_summon_override.is_some() {
            WindowPopupPosition::FollowCursor
        } else {
            cfg.popup_position
        };
        let platform = Arc::clone(&self.runtime.platform);
        let transient_target = if open_settings_immediately {
            None
        } else {
            self.runtime
                .current_foreground_target()
                .filter(|&tok| platform.window_focus.is_transient_popup_target(tok))
        };
        self.non_activating_target = transient_target;
        platform
            .window_frame
            .set_main_window_no_activate_click(transient_target.is_some());

        if let Some((handle, view)) = &self.active_window {
            let was_hidden = self.main_window_hidden;
            let reposition_to_cursor = cursor_summon_override.is_some();
            self.main_window_hidden = false;
            self.pending_open_standby = false;
            let view = view.clone();
            let mut is_pinned = false;
            let mut was_capsule_standby = false;
            let mut live_scale = 1.0_f32;
            let plat_in_win = Arc::clone(&platform);
            let hide_capture = cfg.hide_from_screen_capture;

            let currently_on_settings = view.read(cx).is_on_settings();
            let hidden_popup_ctx = (was_hidden || reposition_to_cursor).then(|| {
                let cursor_pos =
                    cursor_summon_override.or_else(|| platform.display.cursor_screen_pos());
                let cursor_work = cursor_pos
                    .and_then(|(cx_p, cy_p)| platform.display.monitor_work_area_at(cx_p, cy_p))
                    .or_else(|| platform.display.cursor_monitor_work_area());
                let fallback_work = platform.display.main_window_monitor_work_area();
                let all_monitors = platform.display.all_monitor_work_areas();
                let (caret_rect, caret_work) =
                    capture_caret_context(platform.as_ref(), effective_popup_mode);
                let target_scale = self.estimated_target_scale(
                    caret_work
                        .or(cursor_work)
                        .or(fallback_work)
                        .or_else(|| all_monitors.first().copied()),
                    cx,
                );
                let visual_w =
                    if open_settings_immediately || currently_on_settings || !cfg.is_compact_mode {
                        cfg.effective_dual_width()
                    } else {
                        cfg.effective_slim_width()
                    };
                let visual_h = clamp_height_to_work_area(
                    cfg.effective_window_height(),
                    caret_work.or(cursor_work).or(fallback_work),
                    target_scale,
                );
                (
                    visual_w,
                    visual_h,
                    target_scale,
                    cursor_pos,
                    cursor_work,
                    fallback_work,
                    all_monitors,
                    caret_rect,
                    caret_work,
                )
            });

            // Never invoke `window.resize` or `window.activate_window` synchronously inside
            // `handle.update` because moving or activating across monitors triggers synchronous
            // Win32 `WM_DISPLAYCHANGE` / `WM_DPICHANGED` callbacks that re-enter GPUI's borrowed `AppCell`.
            let res = handle.update(cx, |_, window, cx| {
                live_scale = window.scale_factor().max(0.5);
                view.update(cx, |ws, cx| {
                    is_pinned = ws.is_window_pinned();
                    if reposition_to_cursor && ws.stage != FloatingStage::FullPanel {
                        let _ = ws.cancel_pending_geometry();
                        ws.stage = FloatingStage::FullPanel;
                    }
                    was_capsule_standby = !was_hidden
                        && !reposition_to_cursor
                        && ws.stage != FloatingStage::FullPanel;
                    if was_capsule_standby && let Some(target) = settings_target {
                        ws.prepare_settings_target_for_capsule_expand(target, window, cx);
                        ws.restore_full_panel(true, false, window, cx);
                    } else {
                        ws.restore_full_panel(true, false, window, cx);
                        if let Some(target) = settings_target {
                            ws.open_settings_target(target, window, cx);
                        } else {
                            if ws.history_snapshot_dirty && !was_capsule_standby {
                                ws.history_snapshot_dirty = false;
                                ws.history.update(cx, |h, cx| h.refresh_items(cx));
                            }
                            if (was_hidden || reposition_to_cursor)
                                && !ws.is_on_settings()
                                && transient_target.is_none()
                            {
                                ws.history.update(cx, |h, cx| {
                                    h.focus_for_trigger(
                                        SearchFocusTrigger::PanelSummonOrRestore,
                                        window,
                                        cx,
                                    )
                                });
                            }
                        }
                    }
                    if transient_target.is_some() {
                        ws.is_focused = false;
                    }
                });
                plat_in_win.window_frame.remember_main_window();
                let _ = plat_in_win
                    .window_frame
                    .set_main_window_capture_protection(hide_capture);
                if !was_capsule_standby {
                    sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
                }
            });
            if res.is_ok() {
                let keep_topmost = transient_target.is_some()
                    || is_pinned
                    || cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                let show_act = if transient_target.is_some() {
                    MainWindowShowAction::ShowNoActivate { keep_topmost: true }
                } else {
                    MainWindowShowAction::Activate { keep_topmost }
                };
                if let Some((
                    vis_w,
                    vis_h,
                    target_scale,
                    cursor_pos,
                    cursor_work,
                    fallback_work,
                    all_monitors,
                    caret_rect,
                    caret_work,
                )) = hidden_popup_ctx
                {
                    let eff_scale = if target_scale > 0.5 {
                        target_scale
                    } else {
                        live_scale
                    };
                    let phys_w = (vis_w * eff_scale).round() as i32;
                    let phys_h = (vis_h * eff_scale).round() as i32;
                    let phys_margin = (DOCK_MARGIN_LOGICAL * eff_scale).round() as i32;
                    let target_bounds = compute_popup_visual_origin(PopupPositionInput {
                        mode: effective_popup_mode,
                        phys_w,
                        phys_h,
                        margin: phys_margin,
                        cursor_pos,
                        cursor_work_area: cursor_work,
                        caret_rect,
                        caret_work_area: caret_work,
                        remembered_origin: cfg.remembered_window_origin,
                        fallback_work_area: fallback_work,
                        all_work_areas: &all_monitors,
                    })
                    .map(|(px_x, px_y)| (px_x, px_y, phys_w, phys_h, keep_topmost));
                    schedule_main_window_placement(
                        &self.window_placement_gen,
                        target_bounds,
                        Some(show_act),
                        cx,
                    );
                } else if !was_capsule_standby {
                    schedule_main_window_placement(
                        &self.window_placement_gen,
                        None,
                        Some(show_act),
                        cx,
                    );
                } else {
                    schedule_main_window_placement(
                        &self.window_placement_gen,
                        None,
                        Some(MainWindowShowAction::TopmostOnly(keep_topmost)),
                        cx,
                    );
                }
                if transient_target.is_some() {
                    self.last_window_focused = false;
                    self.awaiting_initial_focus = false;
                } else {
                    let focused_now = is_panel_initially_focused(
                        platform.window_focus.is_own_process_foreground(),
                        platform.window_frame.main_window_visual_rect().is_some(),
                    );
                    self.last_window_focused = focused_now;
                    self.awaiting_initial_focus = !focused_now;
                }
                self.panel_opened_at = Some(Instant::now());
                if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                    sm.mark_shown();
                }
                return;
            }
            self.active_window = None;
        }

        if self.main_window_opening {
            self.pending_open_settings = settings_target;
            self.pending_open_standby = false;
            return;
        }

        self.runtime.remember_foreground_window();
        self.main_window_opening = true;
        self.pending_open_settings = settings_target;
        self.pending_open_standby = false;

        let visual_w = if open_settings_immediately || !cfg.is_compact_mode {
            cfg.effective_dual_width()
        } else {
            cfg.effective_slim_width()
        };
        let cursor_pos = cursor_summon_override.or_else(|| platform.display.cursor_screen_pos());
        let cursor_work = cursor_pos
            .and_then(|(cx_p, cy_p)| platform.display.monitor_work_area_at(cx_p, cy_p))
            .or_else(|| platform.display.cursor_monitor_work_area());
        let fallback_work = platform.display.main_window_monitor_work_area();
        let all_monitors = platform.display.all_monitor_work_areas();
        let (caret_rect, caret_work) =
            capture_caret_context(platform.as_ref(), effective_popup_mode);
        let scale_est = self.estimated_target_scale(
            caret_work
                .or(cursor_work)
                .or(fallback_work)
                .or_else(|| all_monitors.first().copied()),
            cx,
        );
        let visual_h = clamp_height_to_work_area(
            cfg.effective_window_height(),
            caret_work.or(cursor_work).or(fallback_work),
            scale_est,
        );
        let pad = window_shadow_margin() * 2.0;

        let est_phys_w = (visual_w * scale_est).round() as i32;
        let est_phys_h = (visual_h * scale_est).round() as i32;
        let est_margin = (DOCK_MARGIN_LOGICAL * scale_est).round() as i32;
        let bounds = compute_initial_popup_window_bounds(
            (visual_w, visual_h),
            scale_est,
            PopupPositionInput {
                mode: effective_popup_mode,
                phys_w: est_phys_w,
                phys_h: est_phys_h,
                margin: est_margin,
                cursor_pos,
                cursor_work_area: cursor_work,
                caret_rect,
                caret_work_area: caret_work,
                remembered_origin: cfg.remembered_window_origin,
                fallback_work_area: fallback_work,
                all_work_areas: &all_monitors,
            },
        )
        .map(WindowBounds::Windowed)
        .unwrap_or_else(|| {
            WindowBounds::centered(None, size(px(visual_w + pad), px(visual_h + pad)), cx)
        });
        let compositor = cx.compositor_name();
        let options = apply_borderless_window_chrome(
            WindowOptions {
                window_bounds: Some(bounds),
                app_id: resolve_window_role_app_id(compositor, AppWindowRole::MainPanel),
                focus: transient_target.is_none(),
                show: true,
                kind: WindowKind::PopUp,
                is_movable: true,
                is_resizable: true,
                is_minimizable: false,
                inactive_frame_interval: None,
                window_min_size: Some(size(
                    px(CAPSULE_IDLE_WIDTH + pad),
                    px(CAPSULE_IDLE_WIDTH + pad),
                )),
                ..Default::default()
            },
            compositor,
        );

        let runtime = Rc::clone(&self.runtime);
        let tx = self.action_tx.clone();
        let wake_actions = Rc::clone(&self.wake_drain);
        let plat_open = Arc::clone(&platform);
        let built_view_slot: Rc<RefCell<Option<Entity<AppWorkspaceView>>>> =
            Rc::new(RefCell::new(None));
        let built_view_capture = Rc::clone(&built_view_slot);
        let open_task = cx.open_window(options, move |window, cx| {
            restore_borderless_window_decorations(window, cx.compositor_name());
            plat_open.window_frame.remember_main_window();
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            let rt = Rc::clone(&runtime);
            let act_tx = tx.clone();
            let wake = Rc::clone(&wake_actions);
            let view = cx.new(|cx| {
                let mut ws = AppWorkspaceView::new(
                    rt,
                    Rc::new(move |act| {
                        let _ = act_tx.send(act);
                        wake();
                    }),
                    window,
                    cx,
                );
                if let Some(target) = settings_target {
                    ws.open_settings_target(target, window, cx);
                }
                ws
            });
            *built_view_capture.borrow_mut() = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });

        let weak_ctrl = self.weak_self.clone();
        cx.spawn(async move |cx| {
            let opened = open_task.await;
            let built_view = built_view_slot.borrow_mut().take();
            cx.update(|cx| {
                let Some(ctrl) = weak_ctrl.upgrade() else {
                    if let Ok(handle) = opened {
                        let any: AnyWindowHandle = handle.into();
                        let _ = any.update(cx, |_, window, _| {
                            window.remove_window();
                        });
                    }
                    return;
                };
                let mut shell = ctrl.borrow_mut();
                shell.main_window_opening = false;
                let latest_settings = shell.pending_open_settings.take();
                let should_standby = shell.pending_open_standby;
                shell.pending_open_standby = false;

                match (opened, built_view) {
                    (Ok(handle), Some(view)) => {
                        let any_handle: AnyWindowHandle = handle.into();
                        let latest_cfg = shell.runtime.snapshot_config();
                        platform.window_frame.remember_main_window();
                        let _ = platform.window_frame.set_main_window_capture_protection(
                            latest_cfg.hide_from_screen_capture,
                        );
                        let mut scale = 1.0_f32;
                        let _ = any_handle.update(cx, |_, window, cx| {
                            scale = window.scale_factor().max(0.5);
                            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
                            if let Some(target) = latest_settings {
                                view.update(cx, |ws, cx| {
                                    ws.open_settings_target(target, window, cx)
                                });
                            } else {
                                view.update(cx, |ws, cx| {
                                    ws.history
                                        .update(cx, |h, cx| h.focus_panel_host(window, cx));
                                });
                            }
                        });
                        shell.active_window = Some((any_handle, view));
                        shell.main_window_hidden = false;

                        if should_standby {
                            let latest_blur = latest_cfg.blur_behavior;
                            if latest_blur == WindowBlurBehavior::DockRightCapsule {
                                shell.restore_capsule_from_fullscreen(cx);
                            } else {
                                shell.hide_panel(cx);
                            }
                            return;
                        }

                        let effective_w = if latest_settings.is_some()
                            || open_settings_immediately
                            || !latest_cfg.is_compact_mode
                        {
                            latest_cfg.effective_dual_width()
                        } else {
                            latest_cfg.effective_slim_width()
                        };
                        let target_scale = shell.estimated_target_scale(
                            caret_work
                                .or(cursor_work)
                                .or(fallback_work)
                                .or_else(|| all_monitors.first().copied()),
                            cx,
                        );
                        let eff_scale = if target_scale > 0.5 {
                            target_scale
                        } else {
                            scale
                        };
                        let phys_w = (effective_w * eff_scale).round() as i32;
                        let phys_h = (visual_h * eff_scale).round() as i32;
                        let phys_margin = (DOCK_MARGIN_LOGICAL * eff_scale).round() as i32;
                        let keep_topmost = transient_target.is_some()
                            || latest_cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                        let show_act = if transient_target.is_some() {
                            MainWindowShowAction::ShowNoActivate { keep_topmost: true }
                        } else {
                            MainWindowShowAction::Activate { keep_topmost }
                        };
                        let target_bounds = compute_popup_visual_origin(PopupPositionInput {
                            mode: if cursor_summon_override.is_some() {
                                WindowPopupPosition::FollowCursor
                            } else {
                                latest_cfg.popup_position
                            },
                            phys_w,
                            phys_h,
                            margin: phys_margin,
                            cursor_pos,
                            cursor_work_area: cursor_work,
                            caret_rect,
                            caret_work_area: caret_work,
                            remembered_origin: latest_cfg.remembered_window_origin,
                            fallback_work_area: fallback_work,
                            all_work_areas: &all_monitors,
                        })
                        .map(|(px_x, px_y)| (px_x, px_y, phys_w, phys_h, keep_topmost));
                        schedule_main_window_placement(
                            &shell.window_placement_gen,
                            target_bounds,
                            Some(show_act),
                            cx,
                        );
                        if transient_target.is_some() {
                            shell.last_window_focused = false;
                            shell.awaiting_initial_focus = false;
                        } else {
                            let focused_now = is_panel_initially_focused(
                                platform.window_focus.is_own_process_foreground(),
                                platform.window_frame.main_window_visual_rect().is_some(),
                            );
                            shell.last_window_focused = focused_now;
                            shell.awaiting_initial_focus = !focused_now;
                        }
                        shell.panel_opened_at = Some(Instant::now());
                        if let Ok(mut sm) = shell.runtime.trigger_sm.lock() {
                            sm.mark_shown();
                        }
                    }
                    (Err(err), _) => {
                        tracing::error!(error = %err, "failed to open ClipboardX floating panel");
                    }
                    (Ok(_), None) => {
                        tracing::error!(
                            "floating panel opened without constructing workspace view"
                        );
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn show_panel(&mut self, cx: &mut App) {
        self.ensure_window(None, None, cx);
    }

    /// Creates the resident floating window directly parked in non-activating `MiniCapsuleIdle`
    /// standby (used for `--minimized` login autostart and Wayland fullscreen capsule remapping).
    pub(super) fn park_initial_capsule_standby(&mut self, cx: &mut App) {
        self.last_window_focused = false;
        self.awaiting_initial_focus = false;
        self.panel_opened_at = None;
        self.suppress_focus_expand_until = Some(Instant::now() + Duration::from_millis(800));
        if self.active_window.is_some() {
            self.restore_capsule_from_fullscreen(cx);
            return;
        }
        self.show_panel(cx);
        self.pending_open_standby = true;
    }

    pub(super) fn summon_panel_at_cursor(&mut self, cursor_pos: (i32, i32), cx: &mut App) {
        self.ensure_window(None, Some(cursor_pos), cx);
    }

    pub(super) fn show_settings_inline(&mut self, cx: &mut App) {
        self.ensure_window(Some(SettingsOpenTarget::Default), None, cx);
    }

    pub(super) fn show_settings_tab_inline(&mut self, tab: SettingsTab, cx: &mut App) {
        self.ensure_window(Some(SettingsOpenTarget::Tab(tab)), None, cx);
    }

    pub(super) fn show_settings_release_notes_inline(&mut self, cx: &mut App) {
        self.ensure_window(Some(SettingsOpenTarget::ReleaseNotesExpanded), None, cx);
    }

    fn trigger_advance_paste_queue(&mut self, cx: &mut App) {
        if self.is_full_panel_visible(cx) {
            self.close_hover_preview(cx);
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
        }
        let _ = self.runtime.advance_sequential_paste_queue();
    }

    fn poll_mouse_hold_trigger(&mut self, cfg: &cbx_model::AppConfig, now: Instant, cx: &mut App) {
        if !cfg.mouse_trigger_button.is_enabled() {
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
            .is_mouse_trigger_button_down(cfg.mouse_trigger_button);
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
            cfg.mouse_hold_threshold_ms,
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

    /// Hides the resident main panel via OS-native visibility toggle (`set_main_window_visible(false)`)
    /// so subsequent hotkey summons reuse the warm GPU surface and view state instantaneously,
    /// falling back to `remove_window()` only on compositors without client-driven remap support.
    pub(super) fn hide_panel(&mut self, cx: &mut App) {
        if self.main_window_opening && self.active_window.is_none() {
            self.pending_open_standby = true;
            if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                sm.mark_hidden();
            }
            return;
        }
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
        let mut full_images = self.runtime.drain_full_image_cache();
        full_images.extend(self.runtime.take_evicted_gpu_images());
        let mut fallback_handle = None;
        if let Some((handle, view)) = self.active_window.as_ref().cloned() {
            let alive = handle
                .update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        let _ = ws.cancel_pending_geometry();
                        ws.dismiss_transient_popovers(cx);
                        ws.history
                            .update(cx, |h, cx| h.focus_panel_host(window, cx));
                    });
                    if let Some(extra) = view.update(cx, |ws, cx| ws.release_full_preview_image(cx))
                    {
                        full_images.push(extra);
                    }
                    for image in full_images.drain(..) {
                        release_gpu_image(image, Some(window), cx);
                    }
                })
                .is_ok();
            if alive {
                self.main_window_hidden = true;
                fallback_handle = Some(handle);
            } else {
                self.active_window = None;
                self.main_window_hidden = false;
                self.runtime.platform.window_frame.reset_main_window();
            }
        } else {
            let _ = bump_effect_gen(&self.window_placement_gen);
        }
        for image in full_images {
            release_gpu_image(image, None, cx);
        }
        if fallback_handle.is_some() {
            schedule_main_window_hide(
                &self.window_placement_gen,
                self.weak_self.clone(),
                fallback_handle,
                cx,
            );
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
        self.quiet_idle_since = None;
        self.idle_reclaim_tier = IdleReclaimTier::Active;
    }

    /// Permanently tears down the resident main window on application exit.
    fn destroy_main_window(&mut self, cx: &mut App) {
        let _ = bump_effect_gen(&self.window_placement_gen);
        self.main_window_opening = false;
        self.pending_open_standby = false;
        self.main_window_hidden = false;
        reset_window_input_arbiter();
        let mut full_images = self.runtime.drain_full_image_cache();
        full_images.extend(self.runtime.take_evicted_gpu_images());
        if let Some((handle, view)) = self.active_window.take() {
            let _ = handle.update(cx, |_, window, cx| {
                if let Some(extra) = view.update(cx, |ws, cx| ws.release_full_preview_image(cx)) {
                    full_images.push(extra);
                }
                for image in full_images.drain(..) {
                    release_gpu_image(image, Some(window), cx);
                }
                window.remove_window();
            });
        }
        for image in full_images {
            release_gpu_image(image, None, cx);
        }
        self.runtime.platform.window_frame.reset_main_window();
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
    }

    /// Gracefully closes all auxiliary windows, flushes pending config writes, checkpoints both
    /// SQLite WAL journals, releases OS hotkey and tray handles, and exits the GPUI application.
    pub(super) fn shutdown_and_quit(&mut self, cx: &mut App) {
        self.close_all_pin_stickers(cx);
        self.destroy_hover_preview(cx);
        self.close_tray_menu(cx);
        self.close_external_context_menu(cx);
        self.close_color_loupe_picker(cx);
        self.destroy_main_window(cx);
        self.runtime.shutdown_gracefully();
        cx.quit();
    }

    fn drain_pending_actions(&mut self, cx: &mut App) {
        while let Ok(closed_sid) = self.pin_close_rx.try_recv() {
            self.pin_stickers.retain(|(sid, _, _)| *sid != closed_sid);
        }

        while let Ok(cmd) = self.tray_menu_rx.try_recv() {
            self.handle_tray_command(cmd, cx);
        }

        while let Ok(act) = self.action_rx.try_recv() {
            match act {
                ShellAction::Panel(PanelRequest::HideWindow) => {
                    self.close_hover_preview(cx);
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let _ = handle.update(cx, |_, _, cx| {
                            view.update(cx, |ws, cx| {
                                if ws.is_window_pinned() {
                                    ws.toggle_window_pin(cx);
                                }
                            });
                        });
                    }
                    // Restore foreground focus to the target external window BEFORE hiding the
                    // resident panel while ClipboardX still owns foreground focus rights.
                    self.runtime.restore_foreground_now();
                    let blur_mode = self.runtime.snapshot_config().blur_behavior;
                    if blur_mode == WindowBlurBehavior::DockRightCapsule {
                        self.last_window_focused = false;
                        self.blur_started_at = None;
                        self.suppress_focus_expand_until =
                            Some(Instant::now() + Duration::from_millis(520));
                        self.enter_standby_for_config(cx);
                    } else {
                        self.hide_panel(cx);
                    }
                }
                ShellAction::Panel(PanelRequest::AfterPaste) => self.handle_after_paste(cx),
                ShellAction::Panel(PanelRequest::OpenSettings) => self.show_settings_inline(cx),
                ShellAction::Panel(PanelRequest::OpenSettingsAbout) => {
                    self.show_settings_tab_inline(SettingsTab::AboutUpdates, cx)
                }
                ShellAction::Panel(PanelRequest::OpenSettingsReleaseNotes) => {
                    self.show_settings_release_notes_inline(cx)
                }
                ShellAction::Panel(PanelRequest::ToggleCompact) => {
                    self.close_hover_preview(cx);
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| ws.toggle_compact_animated(window, cx));
                        });
                    }
                }
                ShellAction::Panel(PanelRequest::ToggleWindowPin) => {
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let mut pinned = false;
                        let _ = handle.update(cx, |_, _, cx| {
                            view.update(cx, |ws, cx| {
                                pinned = ws.toggle_window_pin(cx);
                            });
                        });
                        let cfg = self.runtime.snapshot_config();
                        let topmost = pinned || cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                        schedule_main_window_placement(
                            &self.window_placement_gen,
                            None,
                            Some(MainWindowShowAction::TopmostOnly(topmost)),
                            cx,
                        );
                    }
                }
                ShellAction::Panel(PanelRequest::HoverPreview(req)) => {
                    self.request_hover_preview(req, cx);
                }
                ShellAction::Panel(PanelRequest::PinToScreen(item_id)) => {
                    self.open_pin_sticker(item_id, cx);
                }
                ShellAction::Panel(PanelRequest::AdvancePasteQueue) => {
                    self.trigger_advance_paste_queue(cx);
                }
                ShellAction::Panel(PanelRequest::OpenExternalContextMenu {
                    row_index,
                    row_top_logical_y,
                }) => {
                    self.open_external_context_menu(row_index, row_top_logical_y, cx);
                }
                ShellAction::Panel(PanelRequest::CloseExternalContextMenu) => {
                    self.close_external_context_menu(cx);
                }
                ShellAction::Panel(PanelRequest::StartScreenColorPick) => {
                    self.start_color_loupe_picker(cx);
                }
                ShellAction::ContextPopupAction(ctx_act) => {
                    self.close_external_context_menu(cx);
                    if let Some((handle, view)) = self.active_window.as_ref().cloned() {
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| {
                                ws.history.update(cx, |h, cx| {
                                    h.execute_external_context_action(ctx_act, window, cx);
                                });
                            });
                        });
                    }
                }
                ShellAction::ContextPopupDismissed => {
                    self.close_external_context_menu(cx);
                }
                ShellAction::ColorLoupeFinished(outcome) => {
                    self.handle_color_loupe_finished(outcome, cx);
                }
                ShellAction::CapsuleExpandFull => {
                    self.close_hover_preview(cx);
                    self.show_panel(cx);
                }
                ShellAction::WakeStandby => {
                    self.quiet_idle_since = None;
                }
            }
        }
    }

    fn tick(&mut self, cx: &mut App) {
        self.drain_pending_actions(cx);

        let now = Instant::now();
        let cfg = self.runtime.snapshot_config();
        self.sync_tray_visibility_and_retry(cfg.show_tray_icon, now, cx);
        self.sync_fullscreen_capsule_visibility(&cfg, now, cx);
        self.poll_mouse_hold_trigger(&cfg, now, cx);

        let skip_window_polling = self.is_quiet_standby(cx)
            && self.idle_reclaim_tier != IdleReclaimTier::Active
            && self.tray_menu_window.is_none()
            && self.context_popup_window.is_none()
            && self.color_loupe_window.is_none()
            && !self.hover_preview_visible
            && self.hover_preview_pending.is_none()
            && !is_blind_dragging();

        if !skip_window_polling {
            self.poll_tray_menu_focus(cx);
            self.poll_external_context_menu_focus(cx);
            self.poll_hover_preview_lifecycle(now, cx);
            self.poll_focus_and_docking(cx);
        } else {
            self.runtime.remember_foreground_window();
        }

        let (hk_event, toggle_outcome) = self
            .runtime
            .handle_hotkey_tick(self.is_full_panel_visible(cx));

        if let Some(ev) = hk_event {
            match ev {
                HotkeyEventKind::TogglePanelPressed => match toggle_outcome {
                    TriggerOutcome::Show => {
                        let armed_hotkey_hold = self
                            .runtime
                            .platform
                            .input
                            .is_hotkey_main_key_held(&cfg.toggle_hotkey)
                            && arm_hotkey_hold(&cfg.toggle_hotkey);
                        self.show_panel(cx);
                        if armed_hotkey_hold
                            && let Some((handle, view)) = self.active_window.as_ref().cloned()
                        {
                            let _ = handle.update(cx, |_, window, cx| {
                                view.update(cx, |ws, cx| {
                                    ws.history.update(cx, |h, cx| {
                                        h.focus_panel_host(window, cx);
                                    });
                                });
                            });
                        }
                    }
                    TriggerOutcome::Hide => {
                        if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                            self.hide_panel(cx);
                        } else {
                            self.last_window_focused = false;
                            self.blur_started_at = None;
                            self.suppress_focus_expand_until =
                                Some(Instant::now() + Duration::from_millis(360));
                            self.enter_standby_for_config(cx);
                        }
                    }
                    TriggerOutcome::None => {}
                },
                HotkeyEventKind::TogglePanelReleased => {
                    if toggle_outcome == TriggerOutcome::Hide {
                        if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                            self.hide_panel(cx);
                        } else {
                            self.last_window_focused = false;
                            self.blur_started_at = None;
                            self.suppress_focus_expand_until =
                                Some(Instant::now() + Duration::from_millis(360));
                            self.enter_standby_for_config(cx);
                        }
                    }
                }
                HotkeyEventKind::ToggleCompactPressed => {
                    self.close_hover_preview(cx);
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| ws.toggle_compact_animated(window, cx));
                        });
                    }
                }
                HotkeyEventKind::TogglePausePressed => {
                    let _ = self.runtime.toggle_pause();
                    self.runtime.notify_ui(UiEvent::HistoryUpdated);
                }
                HotkeyEventKind::AdvancePasteQueuePressed => {
                    self.trigger_advance_paste_queue(cx);
                }
            }
        }

        let needs_poll = self
            .runtime
            .trigger_sm
            .lock()
            .map(|sm| sm.needs_modifier_polling())
            .unwrap_or(false);
        if needs_poll {
            let input = &self.runtime.platform.input;
            let held = input.is_hotkey_modifier_held(&cfg.toggle_hotkey)
                || input.is_hotkey_main_key_held(&cfg.toggle_hotkey);
            let outcome = self
                .runtime
                .trigger_sm
                .lock()
                .map(|mut sm| {
                    sm.on_modifier_tick(
                        cfg.hotkey_trigger_mode,
                        held,
                        cfg.hold_threshold_ms,
                        Instant::now(),
                    )
                })
                .unwrap_or(TriggerOutcome::None);
            if outcome == TriggerOutcome::Hide {
                if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                    self.hide_panel(cx);
                } else {
                    self.last_window_focused = false;
                    self.blur_started_at = None;
                    self.suppress_focus_expand_until =
                        Some(Instant::now() + Duration::from_millis(360));
                    self.enter_standby_for_config(cx);
                }
            }
        }

        if is_hotkey_held()
            && poll_hotkey_physical_release(
                self.runtime
                    .platform
                    .input
                    .is_hotkey_main_key_held(&cfg.toggle_hotkey),
            )
            && let Some((handle, view)) = self.active_window.as_ref().cloned()
        {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    ws.history.update(cx, |h, cx| {
                        h.restore_root_focus_if_unlocked(window, cx);
                    });
                });
            });
        }

        if let Some(action) = self.runtime.poll_tray_action() {
            self.handle_tray_action(action, cx);
        }

        let updates = self.runtime.drain_ui_events();
        if !updates.is_empty() {
            if updates.contains(&UiEvent::ShutdownAndRelaunch) {
                self.shutdown_and_quit(cx);
                return;
            }
            if updates.contains(&UiEvent::TogglePanelFromCli) {
                if self.is_full_panel_visible(cx) {
                    if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                        self.hide_panel(cx);
                    } else {
                        self.last_window_focused = false;
                        self.blur_started_at = None;
                        self.suppress_focus_expand_until =
                            Some(Instant::now() + Duration::from_millis(360));
                        self.enter_standby_for_config(cx);
                    }
                } else {
                    self.show_panel(cx);
                }
            } else if updates.contains(&UiEvent::ActivateExistingInstance) {
                self.show_panel(cx);
            }
            let config_changed = updates.contains(&UiEvent::ConfigUpdated);
            let history_changed = updates.contains(&UiEvent::HistoryUpdated);
            let update_changed = updates.contains(&UiEvent::UpdateStateChanged);
            let toast_changed = updates.contains(&UiEvent::ToastUpdated);
            if config_changed {
                let latest_cfg = self.runtime.snapshot_config();
                let is_pinned = !self.main_window_hidden
                    && self
                        .active_window
                        .as_ref()
                        .is_some_and(|(_, view)| view.read(cx).is_window_pinned());
                if !self.main_window_hidden {
                    let topmost =
                        is_pinned || latest_cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                    schedule_main_window_placement(
                        &self.window_placement_gen,
                        None,
                        Some(MainWindowShowAction::TopmostOnly(topmost)),
                        cx,
                    );
                }
                let _ = self
                    .runtime
                    .platform
                    .window_frame
                    .set_main_window_capture_protection(latest_cfg.hide_from_screen_capture);
                self.sync_tray_visibility_and_retry(latest_cfg.show_tray_icon, Instant::now(), cx);
                self.sync_pin_stickers_theme(cx);
            }
            if let Some((handle, view)) = &self.active_window {
                let view = view.clone();
                let is_hidden = self.main_window_hidden;
                let res = handle.update(cx, |_, window, cx| {
                    if is_hidden && !config_changed {
                        if history_changed {
                            view.update(cx, |ws, cx| {
                                ws.history_snapshot_dirty = true;
                                if !ws.runtime.render_snapshot().vault_unlocked {
                                    ws.history.update(cx, |h, cx| {
                                        h.clear_vault_editor_if_locked(window, cx);
                                    });
                                }
                            });
                        }
                    } else {
                        view.update(cx, |ws, cx| {
                            ws.refresh_events(
                                history_changed,
                                config_changed,
                                update_changed,
                                toast_changed,
                                window,
                                cx,
                            )
                        });
                    }
                });
                if res.is_err() {
                    self.active_window = None;
                    self.main_window_hidden = false;
                    if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                        sm.mark_hidden();
                    }
                }
            }
            if history_changed {
                self.quiet_idle_since = None;
                if self.hover_preview_visible
                    && let Some(req) = self.hover_preview_last_req
                {
                    self.show_hover_preview_now(req, cx);
                }
            }
        }

        let now = Instant::now();
        if let Some(trim_due) = self.startup_trim_at
            && now >= trim_due
        {
            self.startup_trim_at = None;
            self.runtime.reclaim_storage_memory();
            self.runtime.platform.system.trim_process_working_set();
        }

        if self.is_quiet_standby(cx) {
            let since = *self.quiet_idle_since.get_or_insert(now);
            let elapsed = now.duration_since(since);
            if let Some(next_tier) = next_idle_reclaim_tier(self.idle_reclaim_tier, elapsed) {
                self.idle_reclaim_tier = next_tier;
                match next_tier {
                    IdleReclaimTier::LightReclaimed => self.perform_light_idle_reclaim(cx),
                    IdleReclaimTier::DeepReclaimed => self.perform_deep_idle_reclaim(cx),
                    IdleReclaimTier::Active => {}
                }
            }
        } else {
            self.quiet_idle_since = None;
            self.idle_reclaim_tier = IdleReclaimTier::Active;
        }
    }
}
