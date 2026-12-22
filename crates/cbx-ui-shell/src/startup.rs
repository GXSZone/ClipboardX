//! Shell controller bootstrap: starts the adaptive event pump and opens the initial floating
//! panel (or parks in capsule/tray standby when launched minimized).
//!
//! Moved verbatim from `shell/mod.rs`; behavior is unchanged.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use cbx_model::{SettingsTab, WindowBlurBehavior};
use cbx_shell_fsm::{
    ExternalContextHoverTracker, HoverAimTracker, IdleReclaimTier, MouseHoldTriggerFsm,
    PanelFocusMode, ShellMachine, TrayRetryState,
};
use gpui_kit::App;

use cbx_runtime::runtime::AppRuntime;
use cbx_ui_core::platform_bridge::effective_blur_behavior;

use super::{ShellAction, ShellController};

impl ShellController {
    /// Launches the background adaptive event pump and opens the initial floating panel
    /// (or parks quietly in capsule/tray standby when `--minimized` is requested at OS login).
    pub fn start(runtime: Rc<AppRuntime>, start_minimized: bool, cx: &mut App) {
        Self::start_with_initial_settings(runtime, start_minimized, None, cx);
    }

    /// Launches the shell controller, optionally opening directly into a specific settings tab
    /// (used by ephemeral `--ui-worker --open-settings <tab>` spawns from the thin daemon).
    pub fn start_with_initial_settings(
        runtime: Rc<AppRuntime>,
        start_minimized: bool,
        initial_settings_tab: Option<SettingsTab>,
        cx: &mut App,
    ) {
        let (action_tx, action_rx) = mpsc::channel();
        let (tray_menu_tx, tray_menu_rx) = mpsc::channel();
        let (pin_close_tx, pin_close_rx) = mpsc::channel();
        let runtime_for_wake = Rc::clone(&runtime);
        let controller = Rc::new(RefCell::new(Self {
            weak_self: Weak::new(),
            runtime,
            active_window: None,
            main_native_handle: None,
            main_window_hidden: false,
            main_window_opening: false,
            pending_open_settings: None,
            pending_open_standby: false,
            tray_menu_window: None,
            tray_menu_native_handle: None,
            tray_menu_opening: false,
            tray_menu_gen: Rc::new(Cell::new(0)),
            context_popup_window: None,
            context_popup_native_handle: None,
            context_popup_opening: false,
            context_popup_non_activating: false,
            context_popup_gen: Rc::new(Cell::new(0)),
            context_hover_tracker: ExternalContextHoverTracker::new(),
            context_hovered_preview_req: None,
            color_loupe_window: None,
            color_loupe_native_handle: None,
            color_loupe_opening: false,
            color_loupe_gen: Rc::new(Cell::new(0)),
            hover_preview_window: None,
            hover_preview_native_handle: None,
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
            panel_focus_mode: PanelFocusMode::PassiveOverlay,
            passive_anchor_target: None,
            panel_opened_at: None,
            blur_started_at: None,
            suppress_focus_expand_until: None,
            suppress_blur_until: Some(Instant::now() + Duration::from_millis(400)),
            quiet_idle_since: None,
            standby_background_dirty_since: None,
            idle_reclaim_tier: IdleReclaimTier::Active,
            startup_trim_at: Some(Instant::now() + Duration::from_millis(450)),
            tray_retry: TrayRetryState::new(),
            last_tray_ignore_next_armed: false,
            capsule_hidden_for_fullscreen: false,
            last_fullscreen_check_at: None,
            last_applied_topmost: None,
            window_bounds_gen: Rc::new(Cell::new(0)),
            window_focus_gen: Rc::new(Cell::new(0)),
            hover_op_gen: Rc::new(Cell::new(0)),
            mouse_hold_fsm: MouseHoldTriggerFsm::new(),
            mouse_hold_epoch: Instant::now(),
            mouse_hold_active: false,
            last_vault_unlocked: false,
            machine: ShellMachine::new(),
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

        let (ext_wake_tx, ext_wake_rx) = crossbeam_channel::bounded::<()>(1);
        let bg_signal = ext_wake_tx.clone();
        // Background runtime wakeups (clipboard capture, storage snapshot publish, OCR, worker IPC)
        // must drain queued events promptly without resetting `quiet_idle_since`; only explicit
        // user interactions emit `ShellAction::WakeStandby`.
        runtime_for_wake.set_ui_wakeup(Arc::new(move || {
            let _ = bg_signal.try_send(());
        }));
        let passive_wake_tx = controller.borrow().action_tx.clone();
        let passive_signal = ext_wake_tx;
        runtime_for_wake
            .platform
            .input
            .set_passive_overlay_wakeup(Some(Arc::new(move || {
                let _ = passive_wake_tx.send(ShellAction::WakeStandby);
                let _ = passive_signal.try_send(());
            })));
        let ext_wake_ctrl = Rc::clone(&controller);
        cx.spawn(async move |cx| {
            loop {
                let rx = ext_wake_rx.clone();
                let ok = cx
                    .background_executor()
                    .spawn(async move { rx.recv().is_ok() })
                    .await;
                if !ok {
                    break;
                }
                cx.update(|cx| {
                    ext_wake_ctrl.borrow_mut().tick(cx);
                });
            }
        })
        .detach();
        controller.borrow_mut().weak_self = Rc::downgrade(&controller);

        if let Some(tab) = initial_settings_tab {
            controller.borrow_mut().show_settings_tab_inline(tab, cx);
        } else if start_minimized {
            let blur_mode = effective_blur_behavior(&controller.borrow().runtime.snapshot_config());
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
}
