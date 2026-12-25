#![forbid(unsafe_code)]

//! Top-level window shell coordinator (`ShellController`) orchestrating the resident
//! floating panel, docked mini-capsule standby, pooled hover preview popup, custom GPUI
//! tray menu, desktop pin stickers, dual-mode global hotkeys, and two-tier standby reclamation.

pub mod capsule;
mod capsule_morph;
mod capsule_restore;
pub mod color_loupe;
pub mod context_popup;
mod deadline_timers;
mod effect_executor;
mod focus_controller;
mod focus_events;
#[cfg(test)]
mod headless_context_menu_tests;
#[cfg(test)]
mod headless_focus_tests;
#[cfg(test)]
mod headless_harness_tests;
#[cfg(test)]
mod headless_narrow_ports_tests;
#[cfg(test)]
mod headless_passive_overlay_tests;
#[cfg(test)]
mod headless_preview_and_batch_tests;
#[cfg(test)]
mod headless_preview_loader_tests;
#[cfg(test)]
mod headless_settings_integration_tests;
#[cfg(test)]
mod headless_shell_tests;
#[cfg(test)]
mod headless_switch_tests;
#[cfg(test)]
mod headless_sync_tests;
#[cfg(test)]
mod headless_ui_tests;
pub(crate) mod host_adapters;
pub mod hover_preview;
mod input_executor;
mod layout_transition;
mod panel_open;
pub mod pin_sticker;
mod popup_coordinator;
mod popup_hover_open;
pub mod smoke;
pub mod startup;
mod sticker_view;
mod transient_slot;
pub mod tray_menu;
mod ui_event_dispatch;
pub mod workspace_view;

pub use cbx_ui_core::platform_bridge::window_shadow_margin;
pub use workspace_view::AppWorkspaceView;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::{Rc, Weak};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::time::Instant;

use cbx_shell_fsm::{FocusInput, InputEvent, InputSession, ShellFocusPolicy};

use cbx_domain::{AppConfig, HotkeyEventKind, LayoutSpec, SettingsTab, WindowRole};
use cbx_platform::TriggerOutcome;
use cbx_platform_shared::NativeWindowHandle;
use cbx_shell_fsm::{
    ExternalContextHoverTracker, HoverAimTracker, IdleReclaimTier, MouseHoldTriggerFsm, ShellInput,
    ShellMachine, TrayRetryState, estimate_display_scale_factor, resolve_visible_panel_topmost,
};
use cbx_ui_primitives::{
    MotionSpec, arm_hotkey_hold, is_hotkey_held, poll_hotkey_physical_release,
    reset_window_input_arbiter,
};
use gpui_kit::{AnyWindowHandle, App, Entity};

use crate::capsule::CAPSULE_IDLE_WIDTH;
use crate::effect_executor::{
    MainWindowPlacement, MainWindowShowAction, bump_effect_gen, is_panel_visible_on_target_monitor,
    schedule_main_window_hide, schedule_main_window_placement,
};
use crate::hover_preview::HoverPreviewPopupView;
use crate::pin_sticker::PinStickerView;
use crate::tray_menu::TrayMenuCommand;
use cbx_host::runtime::AppRuntime;
use cbx_ipc::host::UiEvent;
use cbx_ui_core::image_registry::release_gpu_image;
use cbx_ui_history::{HoverPreviewRequest, HoverPreviewTarget, PanelRequest};

pub(crate) use effect_executor::{
    is_main_window_user_resizing, should_guard_oversized_capsule_render,
};

/// Armed exclusively while the user is dragging one of the 8 border/corner resize handles so
/// programmatic stage transitions never overwrite persisted custom panel dimensions.
pub(crate) static USER_RESIZE_ARMED: AtomicBool = AtomicBool::new(false);

pub(crate) const CAPSULE_DOCK_MARGIN_LOGICAL: f32 = 10.0;
pub(crate) const CAPSULE_SNAP_THRESHOLD_LOGICAL: f32 = 42.0;
pub(crate) const CAPSULE_OVERHANG_ALLOWANCE_LOGICAL: f32 = 16.0;
pub(crate) const CAPSULE_IDLE_RADIUS: f32 = CAPSULE_IDLE_WIDTH * 0.5;
pub(crate) const HOVER_OPEN_DEBOUNCE_MS: u64 = MotionSpec::IMAGE_HOVER_DELAY_MS;
pub(crate) const HOVER_SCRUB_COALESCE_MS: u64 = 20;

use self::transient_slot::{ActivePage, FloatingStage, SettingsOpenTarget};

pub(crate) enum ShellAction {
    Panel(PanelRequest),
    CapsuleExpandFull,
    WakeStandby,
    ContextPopupAction(cbx_ui_history::ContextMenuAction),
    ContextPopupCardResized(cbx_shell_fsm::HoverCardRect),
    ContextPopupDismissed,
    TrayMenuDismissed,
    ColorLoupeFinished(crate::color_loupe::ColorLoupeOutcome),
    /// The view expanded the panel immediately from a still-visible collapsing morph.
    ExpandSummonImmediate(cbx_shell_fsm::SummonKind),
    /// The view started an asynchronous expand from capsule standby with geometry generation `geom_token`.
    CapsuleExpandStarted {
        summon_kind: Option<cbx_shell_fsm::SummonKind>,
        geom_token: u64,
    },
    /// The asynchronous capsule expand for `geom_token` finished presenting.
    CapsuleExpandShown(u64),
    /// A session event raised by the view.
    Input(cbx_shell_fsm::InputEvent),
    /// The main window finished showing for the captured summon session.
    WindowShown(cbx_shell_fsm::SessionId),
    /// The main window gained or lost OS keyboard focus.
    OwnFocusChanged(bool),
    /// The activation requested for this session has run.
    ActivationSettled(cbx_shell_fsm::SessionId),
    /// View or history state read by the focus policy may have changed.
    FocusFactsChanged,
    /// The OS foreground window changed.
    Foreground(cbx_platform_shared::ForegroundChange),
    /// The OS fullscreen application state changed.
    FullscreenChanged(cbx_platform_shared::FullscreenChange),
    /// A desktop pointer button was pressed or released.
    PointerButton(cbx_platform_shared::PointerButtonEvent),
    /// A desktop pointer motion coordinate delivered while an on-demand gesture watch is armed.
    PointerMoved(cbx_domain::ScreenPoint),
    /// The pointer entered or left the hover preview popup card.
    HoverPreviewPointerChanged(bool),
    /// An on-demand hotkey release transition reported by the OS input backend.
    HotkeyRelease(cbx_platform_shared::HotkeyReleaseEvent),
    /// The focus policy's wake-up armed for this instant fired.
    FocusWake(Instant),
    /// The main window's native size-move loop ended.
    ResizeSettled,
    /// A housekeeping timer armed for this instant fired.
    Deadline(deadline_timers::ShellDeadline, Instant),
}

/// Coordinates the single resident borderless floating window, custom shadow hit-test passthrough,
/// docked capsule hover/expand lifecycle, non-activating pooled smart hover preview popup,
/// custom GPUI tray context menu, dual-mode hotkeys, and progressive standby reclamation.
pub struct ShellController {
    pub(crate) weak_self: Weak<RefCell<Self>>,
    pub(crate) runtime: Rc<AppRuntime>,
    pub(crate) images: Rc<cbx_ui_core::image_registry::ImageRegistry>,
    machine: ShellMachine,
    pub(crate) active_window: Option<(AnyWindowHandle, Entity<AppWorkspaceView>)>,
    pub(crate) main_native_handle: Option<NativeWindowHandle>,
    pub(crate) main_window_hidden: bool,
    pub(crate) main_window_opening: bool,
    pub(crate) pending_open_settings: Option<SettingsOpenTarget>,
    pub(crate) pending_open_standby: bool,
    pub(crate) tray_menu_window: Option<(AnyWindowHandle, Instant)>,
    pub(crate) tray_menu_native_handle: Option<NativeWindowHandle>,
    pub(crate) tray_menu_opening: bool,
    pub(crate) tray_menu_gen: Rc<Cell<u64>>,
    pub(crate) context_popup_window: Option<(AnyWindowHandle, Instant)>,
    pub(crate) context_popup_native_handle: Option<NativeWindowHandle>,
    pub(crate) context_popup_opening: bool,
    pub(crate) context_popup_non_activating: bool,
    pub(crate) context_popup_gen: Rc<Cell<u64>>,
    pub(crate) context_hover_tracker: ExternalContextHoverTracker,
    pub(crate) context_hovered_preview_req: Option<HoverPreviewRequest>,
    pub(crate) color_loupe_window: Option<AnyWindowHandle>,
    pub(crate) color_loupe_native_handle: Option<NativeWindowHandle>,
    pub(crate) color_loupe_opening: bool,
    pub(crate) color_loupe_gen: Rc<Cell<u64>>,
    pub(crate) hover_preview_window: Option<(AnyWindowHandle, Entity<HoverPreviewPopupView>)>,
    pub(crate) hover_preview_native_handle: Option<NativeWindowHandle>,
    pub(crate) hover_preview_opening: bool,
    pub(crate) hover_preview_visible: bool,
    pub(crate) hover_preview_active_target: Option<HoverPreviewTarget>,
    pub(crate) hover_preview_last_req: Option<HoverPreviewRequest>,
    pub(crate) hover_preview_last_shown_at: Option<Instant>,
    pub(crate) hover_preview_pending: Option<(HoverPreviewRequest, Instant)>,
    pub(crate) hover_preview_aim_deferred: bool,
    pub(crate) hover_preview_leave_at: Option<Instant>,
    pub(crate) hover_preview_keyboard_pinned: bool,
    pub(crate) hover_aim: HoverAimTracker,
    action_rx: mpsc::Receiver<ShellAction>,
    action_tx: mpsc::Sender<ShellAction>,
    tray_menu_rx: mpsc::Receiver<TrayMenuCommand>,
    pub(crate) tray_menu_tx: mpsc::Sender<TrayMenuCommand>,
    pub(crate) pin_stickers: Vec<(
        u64,
        AnyWindowHandle,
        Option<NativeWindowHandle>,
        Entity<PinStickerView>,
    )>,
    pub(crate) pin_sticker_seq: u64,
    pin_close_rx: mpsc::Receiver<u64>,
    pub(crate) pin_close_tx: mpsc::Sender<u64>,
    pub(crate) wake_drain: Rc<dyn Fn()>,
    /// Wakes the controller from platform threads.
    pub(crate) remote_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Decides when the panel and its menus close; see [`ShellFocusPolicy`].
    pub(crate) focus: ShellFocusPolicy,
    /// Focus facts last sent to the policy.
    pub(crate) focus_facts: Option<focus_events::FocusFacts>,
    /// Lifecycle inputs waiting for the next focus pump, with the instant they happened.
    pub(crate) focus_queue: VecDeque<(Instant, FocusInput)>,
    /// Focus facts may have changed since the last pump.
    pub(crate) focus_dirty: bool,
    pub(crate) focus_pumping: bool,
    /// The policy's pending wake-up and the timer task that delivers it.
    pub(crate) focus_wake: Option<(Instant, gpui_kit::Task<()>)>,
    pub(crate) pointer_watch_armed: bool,
    pub(crate) pointer_motion_watch_armed: bool,
    /// Toggle hotkey spec currently subscribed for on-demand release events (`None` = disarmed).
    pub(crate) hotkey_release_watch_spec: Option<String>,
    /// Housekeeping timers (reclamation, tray retry, startup trim, worker respawn).
    pub(crate) deadlines: deadline_timers::DeadlineTimers,
    pub(crate) awaiting_initial_focus: bool,
    pub(crate) input: InputSession,
    /// Maps an in-flight asynchronous capsule expand `geom_token` to the session it belongs to.
    pub(crate) pending_capsule_expand: Option<(u64, cbx_shell_fsm::SessionId)>,
    /// Platform passive-capture epoch of the session currently armed (`0` = none).
    pub(crate) passive_epoch: u64,
    /// Paste decision taken by the input session during the current paste hand-off.
    pub(crate) paste_decision: Option<input_executor::PasteDecision>,
    pub(crate) suppress_focus_expand_until: Option<Instant>,
    pub(crate) quiet_idle_since: Option<Instant>,
    pub(crate) standby_background_dirty_since: Option<Instant>,
    pub(crate) idle_reclaim_tier: IdleReclaimTier,
    startup_trim_at: Option<Instant>,
    pub(crate) tray_retry: TrayRetryState,
    pub(crate) last_tray_ignore_next_armed: bool,
    pub(crate) capsule_hidden_for_fullscreen: bool,
    pub(crate) fullscreen_watch_armed: bool,
    pub(crate) last_fullscreen_active: bool,
    pub(crate) last_applied_topmost: Option<bool>,
    pub(crate) window_bounds_gen: Rc<Cell<u64>>,
    pub(crate) window_focus_gen: Rc<Cell<u64>>,
    pub(crate) hover_op_gen: Rc<Cell<u64>>,
    pub(crate) mouse_hold_fsm: MouseHoldTriggerFsm,
    pub(crate) last_vault_unlocked: bool,
    pub(crate) reconcile_count: u64,
}

impl ShellController {
    fn schedule_placement(
        &self,
        placement: Option<MainWindowPlacement>,
        action: Option<MainWindowShowAction>,
        cx: &mut App,
    ) {
        schedule_main_window_placement(
            &self.window_bounds_gen,
            &self.window_focus_gen,
            placement,
            action,
            None,
            cx,
        );
    }

    pub(crate) fn is_full_panel_visible(&self, cx: &App) -> bool {
        !self.main_window_hidden
            && self
                .active_window
                .as_ref()
                .is_some_and(|(_, view)| view.read(cx).stage == FloatingStage::FullPanel)
    }

    pub(crate) fn estimated_target_scale(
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

    pub(crate) fn show_panel(&mut self, cx: &mut App) {
        self.ensure_window(None, None, cx);
    }

    pub(crate) fn summon_panel_at_cursor(&mut self, cursor_pos: (i32, i32), cx: &mut App) {
        self.ensure_window(None, Some(cursor_pos), cx);
    }

    pub(crate) fn show_settings_inline(&mut self, cx: &mut App) {
        self.ensure_window(Some(SettingsOpenTarget::Default), None, cx);
    }

    pub(crate) fn show_settings_tab_inline(&mut self, tab: SettingsTab, cx: &mut App) {
        self.ensure_window(Some(SettingsOpenTarget::Tab(tab)), None, cx);
    }

    pub(crate) fn show_settings_release_notes_inline(&mut self, cx: &mut App) {
        self.ensure_window(Some(SettingsOpenTarget::ReleaseNotesExpanded), None, cx);
    }

    /// Hides the resident main panel via OS-native visibility toggle (`set_main_window_visible(false)`)
    /// so subsequent hotkey summons reuse the warm GPU surface and view state instantaneously,
    /// falling back to `remove_window()` only on compositors without client-driven remap support.
    pub(crate) fn hide_panel(&mut self, cx: &mut App) {
        self.run_input(InputEvent::Hide, cx);
        if self.main_window_opening && self.active_window.is_none() {
            self.pending_open_standby = true;
            if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                sm.mark_hidden();
            }
            return;
        }
        reset_window_input_arbiter();
        self.transition_machine(ShellInput::PanelHidden);
        self.close_hover_preview(cx);
        self.close_external_context_menu(cx);
        if self
            .runtime
            .platform
            .window_focus
            .is_own_process_foreground()
        {
            self.runtime.paste().restore_foreground_now();
        }
        let mut full_images = self.images.drain_full_image_cache();
        full_images.extend(self.images.take_evicted_gpu_images());
        let mut fallback_handle = None;
        if let Some((handle, view)) = self.active_window.as_ref().cloned() {
            let alive = handle
                .update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        ws.commit_user_resize_if_armed(window, cx);
                        let _ = ws.cancel_pending_geometry();
                        ws.dismiss_transient_popovers(cx);
                        ws.history
                            .update(cx, |h, cx| h.focus_panel_host(window, cx));
                    });
                    if let Some(extra) =
                        view.update(cx, |ws, cx| ws.reclaim_light_idle_caches(window, cx))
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
                self.unbind_main_window_handle();
            }
        } else {
            let _ = bump_effect_gen(&self.window_bounds_gen);
            let _ = bump_effect_gen(&self.window_focus_gen);
        }
        for image in full_images {
            release_gpu_image(image, None, cx);
        }
        if fallback_handle.is_some() {
            schedule_main_window_hide(
                &self.window_bounds_gen,
                &self.window_focus_gen,
                self.weak_self.clone(),
                fallback_handle,
                cx,
            );
        }
        self.runtime
            .platform
            .window_frame
            .set_main_window_no_activate_click(false);
        self.last_applied_topmost = None;
        self.awaiting_initial_focus = false;
        self.queue_focus(FocusInput::PanelHidden);
        self.runtime.history().set_ui_visible(false);
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_hidden();
        }
        self.quiet_idle_since = None;
        self.standby_background_dirty_since = None;
        self.idle_reclaim_tier = IdleReclaimTier::Active;
    }

    fn drain_pending_actions(&mut self, cx: &mut App) {
        while let Ok(closed_sid) = self.pin_close_rx.try_recv() {
            let platform = Arc::clone(&self.runtime.platform);
            self.pin_stickers.retain(|(sid, _, native, _)| {
                if *sid == closed_sid {
                    if let Some(h) = *native {
                        platform
                            .window_frame
                            .unbind_window_role(WindowRole::PinSticker, Some(h));
                    }
                    false
                } else {
                    true
                }
            });
        }

        while let Ok(cmd) = self.tray_menu_rx.try_recv() {
            self.handle_tray_command(cmd, cx);
        }

        while let Ok(act) = self.action_rx.try_recv() {
            self.focus_dirty = true;
            match act {
                ShellAction::Panel(PanelRequest::HideWindow) => {
                    self.close_hover_preview(cx);
                    // Restore foreground focus to the target external window BEFORE hiding the
                    // resident panel while ClipboardX still owns foreground focus rights.
                    self.runtime.paste().restore_foreground_now();
                    self.dismiss_panel_explicitly(520, cx);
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
                        let mut on_settings = false;
                        let _ = handle.update(cx, |_, _, cx| {
                            view.update(cx, |ws, cx| {
                                let desired = ws.history.read(cx).is_window_pinned();
                                pinned = if desired != ws.is_window_pinned() {
                                    ws.set_window_pinned(desired, cx)
                                } else {
                                    ws.toggle_window_pin(cx)
                                };
                                on_settings = ws.is_on_settings();
                            });
                        });
                        let topmost = resolve_visible_panel_topmost(
                            on_settings,
                            self.runtime.shell().has_active_modal_dialog(),
                            pinned,
                        );
                        self.last_applied_topmost = Some(topmost);
                        self.schedule_placement(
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
                ShellAction::Panel(PanelRequest::ImeComposition(composing)) => {
                    let session = self.input.current_session();
                    let event = if composing {
                        InputEvent::ImeStarted { session }
                    } else {
                        InputEvent::ImeEnded { session }
                    };
                    self.run_input(event, cx);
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
                ShellAction::ContextPopupCardResized(card) => {
                    self.context_hover_tracker.update_menu_card(
                        card,
                        self.runtime.platform.display.cursor_screen_pos(),
                        Instant::now(),
                    );
                }
                ShellAction::ContextPopupDismissed => {
                    self.close_external_context_menu(cx);
                }
                ShellAction::TrayMenuDismissed => {
                    self.close_tray_menu(cx);
                }
                ShellAction::ColorLoupeFinished(outcome) => {
                    self.handle_color_loupe_finished(outcome, cx);
                }
                ShellAction::CapsuleExpandFull => {
                    self.close_hover_preview(cx);
                    self.show_panel(cx);
                }
                ShellAction::WakeStandby => {
                    if cbx_shell_fsm::should_reset_idle_reclaim_on_wakeup(true) {
                        self.quiet_idle_since = None;
                    }
                }
                ShellAction::ExpandSummonImmediate(kind) => {
                    self.pending_capsule_expand = None;
                    self.queue_focus(FocusInput::PanelExpanded);
                    self.summon_input(kind, cx);
                    let session = self.input.current_session();
                    self.on_main_window_shown(session, cx);
                }
                ShellAction::CapsuleExpandStarted {
                    summon_kind,
                    geom_token,
                } => {
                    if let Some(kind) = summon_kind {
                        self.queue_focus(FocusInput::PanelExpanded);
                        self.summon_input(kind, cx);
                    }
                    let session = self.input.current_session();
                    self.pending_capsule_expand = Some((geom_token, session));
                }
                ShellAction::CapsuleExpandShown(geom_token) => {
                    if let Some((expected_token, session)) = self.pending_capsule_expand
                        && expected_token == geom_token
                    {
                        self.pending_capsule_expand = None;
                        self.on_main_window_shown(session, cx);
                    }
                }
                ShellAction::Input(event) => self.run_input(event, cx),
                ShellAction::WindowShown(session) => self.on_main_window_shown(session, cx),
                ShellAction::OwnFocusChanged(gained) => self.on_own_focus_changed(gained, cx),
                ShellAction::ActivationSettled(session) => self.on_activation_settled(session, cx),
                ShellAction::FocusFactsChanged => {
                    if self.hover_preview_visible {
                        self.evaluate_hover_preview_lifecycle(None, Instant::now(), cx);
                    }
                }
                ShellAction::Foreground(change) => self.on_foreground_changed(change),
                ShellAction::FullscreenChanged(change) => self.on_fullscreen_changed(change, cx),
                ShellAction::PointerButton(event) => self.on_pointer_button(event, cx),
                ShellAction::PointerMoved(pos) => self.on_pointer_moved(pos, cx),
                ShellAction::HoverPreviewPointerChanged(inside) => {
                    self.on_hover_preview_pointer_changed(inside, cx);
                }
                ShellAction::HotkeyRelease(event) => self.on_hotkey_release(event, cx),
                ShellAction::FocusWake(armed_for) => self.on_focus_wake(armed_for),
                ShellAction::ResizeSettled => self.commit_pending_window_dimensions(cx),
                ShellAction::Deadline(kind, armed_for) => self.on_deadline(kind, armed_for, cx),
            }
        }
        self.drain_passive_overlay_keys(cx);
        self.pump_focus(cx);
        self.sync_deadlines(cx);
    }

    /// Event-driven shell drain and reconciliation entry point; invoked only by OS/runtime wakeups
    /// and one-shot deadline timers with zero periodic polling.
    pub(crate) fn drain_and_reconcile(&mut self, cx: &mut App) {
        self.reconcile_count = self.reconcile_count.wrapping_add(1);
        cbx_host::perf_trace::mark("shell_reconcile");
        self.drain_pending_actions(cx);

        let cfg = self.runtime.config().snapshot_config();
        self.drain_hotkey_events(&cfg, cx);
        self.sync_hotkey_release_watch(&cfg, cx);

        while let Some(action) = self.runtime.poll_tray_action() {
            self.handle_tray_action(action, cx);
        }

        if self.apply_tick_ui_events(&cfg, cx) {
            return;
        }
        self.pump_focus(cx);
        self.sync_deadlines(cx);
    }

    /// Drains all queued global hotkey events and applies their trigger outcomes.
    fn drain_hotkey_events(&mut self, cfg: &AppConfig, cx: &mut App) {
        while let (Some(ev), toggle_outcome) =
            self.runtime
                .handle_hotkey_tick(is_panel_visible_on_target_monitor(
                    self,
                    cfg.portable.follow_cursor_monitor,
                    cx,
                ))
        {
            match ev {
                HotkeyEventKind::TogglePanelPressed => match toggle_outcome {
                    TriggerOutcome::Show => {
                        cbx_host::perf_trace::mark("toggle_show");
                        let armed_hotkey_hold = self
                            .runtime
                            .platform
                            .input
                            .is_hotkey_main_key_held(&cfg.portable.toggle_hotkey)
                            && arm_hotkey_hold(&cfg.portable.toggle_hotkey);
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
                        cbx_host::perf_trace::mark("toggle_hide");
                        self.dismiss_panel_explicitly(360, cx);
                    }
                    TriggerOutcome::None => {}
                },
                HotkeyEventKind::TogglePanelReleased => {
                    if toggle_outcome == TriggerOutcome::Hide {
                        self.dismiss_panel_explicitly(360, cx);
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
                    let _ = self.runtime.capture().toggle_pause();
                    self.runtime.shell().notify_ui(UiEvent::HistoryUpdated);
                }
                HotkeyEventKind::AdvancePasteQueuePressed => {
                    self.trigger_advance_paste_queue(cx);
                }
                HotkeyEventKind::QuickPasteSlot(slot) => {
                    self.trigger_quick_paste_slot(slot, cx);
                }
            }
        }
    }

    /// Subscribes to on-demand OS key-up transitions only while a hold-to-peek/hybrid session or
    /// physical main-key hold is active, and unsubscribes immediately once released or hidden.
    fn sync_hotkey_release_watch(&mut self, cfg: &AppConfig, cx: &mut App) {
        let needs_hold_watch = self
            .runtime
            .trigger_sm
            .lock()
            .map(|sm| sm.needs_modifier_polling())
            .unwrap_or(false);
        let needs_key_watch = is_hotkey_held();
        let wanted_spec = (needs_hold_watch || needs_key_watch)
            .then(|| cfg.portable.toggle_hotkey.trim().to_owned())
            .filter(|s| !s.is_empty());

        if wanted_spec == self.hotkey_release_watch_spec {
            return;
        }
        match wanted_spec {
            None => {
                let _ = self.runtime.platform.input.watch_hotkey_release(None);
                self.hotkey_release_watch_spec = None;
            }
            Some(spec) => {
                let tx = self.action_tx.clone();
                let wake = self.remote_wake.clone();
                let sink: cbx_platform_shared::HotkeyReleaseSink = Arc::new(move |ev| {
                    if tx.send(ShellAction::HotkeyRelease(ev)).is_ok()
                        && let Some(cb) = &wake
                    {
                        cb();
                    }
                });
                if self
                    .runtime
                    .platform
                    .input
                    .watch_hotkey_release(Some((&spec, sink)))
                {
                    self.hotkey_release_watch_spec = Some(spec);
                    // Re-check once after subscribing in case release raced before registration.
                    let main_held = self
                        .runtime
                        .platform
                        .input
                        .is_hotkey_main_key_held(&cfg.portable.toggle_hotkey);
                    let mod_held = self
                        .runtime
                        .platform
                        .input
                        .is_hotkey_modifier_held(&cfg.portable.toggle_hotkey);
                    if !main_held || !mod_held {
                        self.on_hotkey_release(
                            cbx_platform_shared::HotkeyReleaseEvent {
                                occurred_at: Instant::now(),
                                main_key_held: main_held,
                                modifier_held: mod_held,
                            },
                            cx,
                        );
                    }
                } else {
                    // Platform cannot observe global key-up (e.g. Wayland or untrusted macOS):
                    // clear any latched main-key hold so focus restoration never stalls.
                    let _ = self.runtime.platform.input.watch_hotkey_release(None);
                    self.hotkey_release_watch_spec = None;
                    if is_hotkey_held() && poll_hotkey_physical_release(false) {
                        self.restore_root_focus_after_hotkey_release(cx);
                    }
                }
            }
        }
    }

    /// Handles an event-driven hotkey release transition reported by the OS backend.
    fn on_hotkey_release(&mut self, ev: cbx_platform_shared::HotkeyReleaseEvent, cx: &mut App) {
        if is_hotkey_held() && poll_hotkey_physical_release(ev.main_key_held) {
            self.restore_root_focus_after_hotkey_release(cx);
        }
        let cfg = self.runtime.config().snapshot_config();
        let outcome = self
            .runtime
            .trigger_sm
            .lock()
            .map(|mut sm| {
                sm.on_hotkey_release_event(
                    cfg.portable.hotkey_trigger_mode,
                    ev.main_key_held,
                    ev.modifier_held,
                    cfg.portable.hold_threshold_ms,
                    ev.occurred_at,
                )
            })
            .unwrap_or(TriggerOutcome::None);
        if outcome == TriggerOutcome::Hide {
            self.dismiss_panel_explicitly(360, cx);
        }
        self.sync_hotkey_release_watch(&cfg, cx);
    }

    /// Restores root focus once the physical hotkey main key has been released.
    fn restore_root_focus_after_hotkey_release(&mut self, cx: &mut App) {
        if let Some((handle, view)) = self.active_window.as_ref().cloned() {
            let _ = handle.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    ws.history.update(cx, |h, cx| {
                        h.restore_root_focus_if_unlocked(window, cx);
                    });
                });
            });
        }
    }

    /// Dispatches drained UI events and applies config/history/update refreshes; returns true on shutdown.
    fn apply_tick_ui_events(&mut self, cfg: &AppConfig, cx: &mut App) -> bool {
        let updates = self.runtime.drain_ui_events();
        if !updates.is_empty() {
            let outcome = ui_event_dispatch::dispatch_ui_events(
                self,
                &updates,
                cfg.portable.follow_cursor_monitor,
                cx,
            );
            if outcome.shutdown_requested {
                return true;
            }
            let config_changed = outcome.config_changed;
            let history_changed = outcome.history_changed;
            let update_changed = outcome.update_changed;
            let toast_changed = outcome.toast_changed;
            if config_changed {
                let latest_cfg = self.runtime.config().snapshot_config();
                let mut is_favorite = false;
                let mut on_settings = false;
                if !self.main_window_hidden
                    && let Some((_, view)) = &self.active_window
                {
                    let ws = view.read(cx);
                    is_favorite = ws.is_window_pinned();
                    on_settings = ws.is_on_settings();
                }
                if !self.main_window_hidden {
                    let topmost = resolve_visible_panel_topmost(
                        on_settings,
                        self.runtime.shell().has_active_modal_dialog(),
                        is_favorite,
                    );
                    self.last_applied_topmost = Some(topmost);
                    self.schedule_placement(
                        None,
                        Some(MainWindowShowAction::TopmostOnly(topmost)),
                        cx,
                    );
                }
                let _ = self
                    .runtime
                    .platform
                    .window_frame
                    .set_main_window_capture_protection(
                        latest_cfg.portable.hide_from_screen_capture,
                    );
                self.sync_tray_visibility_and_retry(
                    latest_cfg.portable.show_tray_icon,
                    Instant::now(),
                    cx,
                );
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
                                if !ws.runtime.history().render_snapshot().vault_unlocked {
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
                    self.forget_lost_main_window(cx);
                }
            }
            if history_changed {
                let vault_unlocked = self.runtime.history().render_snapshot().vault_unlocked;
                self.sync_vault_lock_transition(vault_unlocked, cx);
                self.refresh_pin_stickers_from_storage(cx);
                self.on_history_changed_for_idle_reclaim(cx);
                if self.hover_preview_visible
                    && let Some(req) = self.hover_preview_last_req
                {
                    self.show_hover_preview_now(req, cx);
                }
            }
        }

        false
    }
}

fn build_main_window_placement(
    placement: cbx_shell_fsm::ResolvedPopupPlacement,
    keep_topmost: bool,
    restore_min_visual_size: Option<(f32, f32)>,
) -> Option<MainWindowPlacement> {
    placement
        .visual_origin
        .map(|(px_x, px_y)| MainWindowPlacement {
            x: px_x,
            y: px_y,
            phys_w: placement.phys_w,
            phys_h: placement.phys_h,
            shadow_scale_and_radius: Some((placement.scale, LayoutSpec::WINDOW_RADIUS)),
            keep_topmost,
            restore_min_visual_size,
        })
}
