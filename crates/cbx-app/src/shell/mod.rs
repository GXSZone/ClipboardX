//! Top-level window shell coordinator (`ShellController`) orchestrating the resident
//! floating panel, docked mini-capsule standby, pooled hover preview popup, custom GPUI
//! tray menu, desktop pin stickers, dual-mode global hotkeys, and two-tier standby reclamation.

pub mod capsule;
mod capsule_morph;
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
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cbx_model::{AppWindowRole, HotkeyEventKind, LayoutSpec, SettingsTab, WindowBlurBehavior};
use cbx_platform_bundle::TriggerOutcome;
use cbx_shell_fsm::{
    DOCK_MARGIN_LOGICAL, HoverAimTracker, IdleReclaimTier, PopupPositionInput, TrayRetryState,
    clamp_height_to_work_area, compute_popup_visual_origin, estimate_display_scale_factor,
    next_idle_reclaim_tier,
};
use cbx_ui_primitives::{
    arm_hotkey_hold, is_blind_dragging, is_hotkey_held, poll_hotkey_physical_release,
    reset_window_input_arbiter,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Entity, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, px, size,
};

use crate::history::{HoverPreviewRequest, HoverPreviewTarget, PanelRequest};
use crate::image_registry::release_gpu_image;
use crate::platform_bridge::{is_panel_initially_focused, resolve_window_role_app_id};
use crate::runtime::{AppRuntime, UiEvent};
use crate::shell::capsule::{CAPSULE_IDLE_HEIGHT, CAPSULE_IDLE_WIDTH};
use crate::shell::effect_executor::{
    bump_effect_gen, compute_initial_popup_window_bounds, schedule_main_window_placement,
    sync_native_shadow_region,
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
pub(super) const CAPSULE_LEAVE_COLLAPSE_MS: u64 = 650;
pub(super) const HOVER_OPEN_DEBOUNCE_MS: u64 = 110;
pub(super) const HOVER_SCRUB_COALESCE_MS: u64 = 20;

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
}

/// Coordinates the single resident borderless floating window, custom shadow hit-test passthrough,
/// docked capsule hover/expand lifecycle, non-activating pooled smart hover preview popup,
/// custom GPUI tray context menu, dual-mode hotkeys, and progressive standby reclamation.
pub struct ShellController {
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) active_window: Option<(AnyWindowHandle, Entity<AppWorkspaceView>)>,
    pub(super) tray_menu_window: Option<(AnyWindowHandle, Instant)>,
    pub(super) hover_preview_window: Option<(AnyWindowHandle, Entity<HoverPreviewPopupView>)>,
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
            runtime,
            active_window: None,
            tray_menu_window: None,
            hover_preview_window: None,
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
        }));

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

        if start_minimized {
            let blur_mode = controller.borrow().runtime.snapshot_config().blur_behavior;
            if blur_mode == WindowBlurBehavior::DockRightCapsule {
                controller.borrow_mut().show_panel(cx);
                controller.borrow_mut().last_window_focused = false;
                controller.borrow_mut().awaiting_initial_focus = false;
                controller.borrow_mut().panel_opened_at = None;
                controller.borrow_mut().suppress_focus_expand_until =
                    Some(Instant::now() + Duration::from_millis(800));
                controller.borrow_mut().enter_standby_for_config(cx);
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

    fn is_full_panel_visible(&self, cx: &App) -> bool {
        self.active_window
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
        let logical_size = cx.primary_display().map(|d| {
            let b = d.bounds();
            (f32::from(b.size.width), f32::from(b.size.height))
        });
        estimate_display_scale_factor(work, logical_size)
    }

    fn ensure_window(&mut self, settings_target: Option<Option<SettingsTab>>, cx: &mut App) {
        let open_settings_immediately = settings_target.is_some();
        let target_tab = settings_target.flatten();
        self.runtime.remember_foreground_window();
        self.capsule_hidden_for_fullscreen = false;
        self.quiet_idle_since = None;
        self.idle_reclaim_tier = IdleReclaimTier::Active;
        self.close_hover_preview(cx);
        self.close_tray_menu(cx);
        self.suppress_blur_until = Some(Instant::now() + Duration::from_millis(380));
        self.blur_started_at = None;

        let cfg = self.runtime.snapshot_config();
        let platform = Arc::clone(&self.runtime.platform);

        if let Some((handle, view)) = &self.active_window {
            let view = view.clone();
            let mut is_pinned = false;
            let mut was_capsule_standby = false;
            let plat_in_win = Arc::clone(&platform);
            let hide_capture = cfg.hide_from_screen_capture;
            let res = handle.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    is_pinned = ws.is_window_pinned();
                    was_capsule_standby = ws.stage != FloatingStage::FullPanel;
                    if was_capsule_standby && open_settings_immediately {
                        ws.prepare_settings_for_capsule_expand(target_tab, window, cx);
                        ws.restore_full_panel(true, false, window, cx);
                    } else {
                        ws.restore_full_panel(true, false, window, cx);
                        if open_settings_immediately {
                            ws.open_settings(target_tab, window, cx);
                        } else if ws.history_snapshot_dirty && !was_capsule_standby {
                            ws.history_snapshot_dirty = false;
                            ws.history.update(cx, |h, cx| h.refresh_items(cx));
                        }
                    }
                });
                plat_in_win.window_frame.remember_main_window();
                let _ = plat_in_win
                    .window_frame
                    .set_main_window_capture_protection(hide_capture);
                if !was_capsule_standby {
                    window.activate_window();
                    sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
                }
            });
            if res.is_ok() {
                let keep_topmost = is_pinned || cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                if !was_capsule_standby {
                    schedule_main_window_placement(
                        &self.window_placement_gen,
                        None,
                        Some(keep_topmost),
                        None,
                        cx,
                    );
                } else {
                    schedule_main_window_placement(
                        &self.window_placement_gen,
                        None,
                        None,
                        Some(keep_topmost),
                        cx,
                    );
                }
                let focused_now = is_panel_initially_focused(
                    platform.window_focus.is_own_process_foreground(),
                    platform.window_frame.main_window_visual_rect().is_some(),
                );
                self.last_window_focused = focused_now;
                self.awaiting_initial_focus = !focused_now;
                self.panel_opened_at = Some(Instant::now());
                if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                    sm.mark_shown();
                }
                return;
            }
            self.active_window = None;
        }

        self.runtime.remember_foreground_window();

        let visual_w = if open_settings_immediately || !cfg.is_compact_mode {
            cfg.effective_dual_width()
        } else {
            cfg.effective_slim_width()
        };
        let cursor_pos = platform.display.cursor_screen_pos();
        let cursor_work = platform.display.cursor_monitor_work_area();
        let fallback_work = platform.display.main_window_monitor_work_area();
        let all_monitors = platform.display.all_monitor_work_areas();
        let (caret_rect, caret_work) = capture_caret_context(platform.as_ref(), cfg.popup_position);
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
                mode: cfg.popup_position,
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
            WindowBounds::centered(size(px(visual_w + pad), px(visual_h + pad)), cx)
        });
        let options = WindowOptions {
            window_bounds: Some(bounds),
            app_id: resolve_window_role_app_id(cx.compositor_name(), AppWindowRole::MainPanel),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: true,
            is_minimizable: false,
            inactive_frame_interval: None,
            window_min_size: Some(size(
                px(CAPSULE_IDLE_WIDTH + pad),
                px(CAPSULE_IDLE_HEIGHT + pad),
            )),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let runtime = Rc::clone(&self.runtime);
        let tx = self.action_tx.clone();
        let wake_actions = Rc::clone(&self.wake_drain);
        let plat_open = Arc::clone(&platform);
        let mut built_view: Option<Entity<AppWorkspaceView>> = None;
        let opened = cx.open_window(options, |window, cx| {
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
                if open_settings_immediately {
                    ws.open_settings(target_tab, window, cx);
                }
                ws
            });
            built_view = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });

        match (opened, built_view) {
            (Ok(handle), Some(view)) => {
                let any_handle: AnyWindowHandle = handle.into();
                platform.window_frame.remember_main_window();
                let _ = platform
                    .window_frame
                    .set_main_window_capture_protection(cfg.hide_from_screen_capture);
                let mut scale = 1.0_f32;
                let _ = any_handle.update(cx, |_, window, _| {
                    scale = window.scale_factor().max(0.5);
                    sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
                });
                let phys_w = (visual_w * scale).round() as i32;
                let phys_h = (visual_h * scale).round() as i32;
                let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
                let keep_topmost = cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                let target_bounds = compute_popup_visual_origin(PopupPositionInput {
                    mode: cfg.popup_position,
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
                    Some(keep_topmost),
                    None,
                    cx,
                );
                let focused_now = is_panel_initially_focused(
                    platform.window_focus.is_own_process_foreground(),
                    platform.window_frame.main_window_visual_rect().is_some(),
                );
                self.active_window = Some((any_handle, view));
                self.last_window_focused = focused_now;
                self.awaiting_initial_focus = !focused_now;
                self.panel_opened_at = Some(Instant::now());
                if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                    sm.mark_shown();
                }
            }
            (Err(err), _) => {
                tracing::error!(error = %err, "failed to open ClipboardX floating panel");
            }
            (Ok(_), None) => {
                tracing::error!("floating panel opened without constructing workspace view");
            }
        }
    }

    pub(super) fn show_panel(&mut self, cx: &mut App) {
        self.ensure_window(None, cx);
    }

    pub(super) fn show_settings_inline(&mut self, cx: &mut App) {
        self.ensure_window(Some(None), cx);
    }

    pub(super) fn show_settings_tab_inline(&mut self, tab: SettingsTab, cx: &mut App) {
        self.ensure_window(Some(Some(tab)), cx);
    }

    pub(super) fn hide_panel(&mut self, cx: &mut App) {
        let _ = bump_effect_gen(&self.window_placement_gen);
        reset_window_input_arbiter();
        self.destroy_hover_preview(cx);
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

    /// Gracefully closes all auxiliary windows, flushes pending config writes, checkpoints both
    /// SQLite WAL journals, releases OS hotkey and tray handles, and exits the GPUI application.
    pub(super) fn shutdown_and_quit(&mut self, cx: &mut App) {
        self.close_all_pin_stickers(cx);
        self.destroy_hover_preview(cx);
        self.close_tray_menu(cx);
        self.hide_panel(cx);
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
                    let blur_mode = self.runtime.snapshot_config().blur_behavior;
                    if blur_mode == WindowBlurBehavior::DockRightCapsule {
                        self.last_window_focused = false;
                        self.blur_started_at = None;
                        self.suppress_focus_expand_until =
                            Some(Instant::now() + Duration::from_millis(520));
                        self.enter_standby_for_config(cx);
                        self.runtime.restore_foreground_now();
                    } else {
                        self.hide_panel(cx);
                        self.runtime.restore_foreground_now();
                    }
                }
                ShellAction::Panel(PanelRequest::AfterPaste) => self.handle_after_paste(cx),
                ShellAction::Panel(PanelRequest::OpenSettings) => self.show_settings_inline(cx),
                ShellAction::Panel(PanelRequest::OpenSettingsAbout) => {
                    self.show_settings_tab_inline(SettingsTab::AboutUpdates, cx)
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
                            None,
                            Some(topmost),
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

        let skip_window_polling = self.is_quiet_standby(cx)
            && self.idle_reclaim_tier != IdleReclaimTier::Active
            && self.tray_menu_window.is_none()
            && !self.hover_preview_visible
            && self.hover_preview_pending.is_none()
            && !is_blind_dragging();

        if !skip_window_polling {
            self.poll_tray_menu_focus(cx);
            self.poll_hover_preview_lifecycle(now, cx);
            self.poll_focus_and_docking(cx);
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
                        h.focus_search_if_unlocked(window, cx);
                    });
                });
            });
        }

        if let Some(action) = self.runtime.poll_tray_action() {
            self.handle_tray_action(action, cx);
        }

        let updates = self.runtime.drain_ui_events();
        if !updates.is_empty() {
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
                let is_pinned = self
                    .active_window
                    .as_ref()
                    .is_some_and(|(_, view)| view.read(cx).is_window_pinned());
                let topmost = is_pinned || latest_cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                schedule_main_window_placement(
                    &self.window_placement_gen,
                    None,
                    None,
                    Some(topmost),
                    cx,
                );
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
                let res = handle.update(cx, |_, window, cx| {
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
                });
                if res.is_err() {
                    self.active_window = None;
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
