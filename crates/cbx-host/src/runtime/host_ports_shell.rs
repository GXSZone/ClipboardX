//! Shell-controller coordination port adapter for [`AppRuntime`].
//!
//! Encapsulates internal runtime locks (`trigger_sm`) and shell-level tray/wakeup/supervisor
//! entry points so `ShellController` never touches `AppRuntime` directly.

use std::sync::Arc;
use std::time::Instant;

use cbx_domain::{HotkeyEventKind, HotkeyTriggerMode, TrayAction};
use cbx_ipc::host::{HotkeyTriggerDecision, ShellControlPort, UiEvent as HostUiEvent};

use super::AppRuntime;

impl ShellControlPort for AppRuntime {
    fn drain_ui_events(&self) -> Vec<HostUiEvent> {
        AppRuntime::drain_ui_events(self)
    }

    fn set_ui_wakeup(&self, wakeup: Arc<dyn Fn() + Send + Sync>) {
        AppRuntime::set_ui_wakeup(self, wakeup);
    }

    fn poll_tray_action(&self) -> Option<TrayAction> {
        AppRuntime::poll_tray_action(self)
    }

    fn has_tray(&self) -> bool {
        AppRuntime::has_tray(self)
    }

    fn ensure_tray_created(&self) -> bool {
        AppRuntime::ensure_tray_created(self)
    }

    fn destroy_tray(&self) {
        AppRuntime::destroy_tray(self);
    }

    fn sync_tray_labels(&self) {
        AppRuntime::sync_tray_labels(self);
    }

    fn has_degraded_background_supervisors(&self) -> bool {
        AppRuntime::has_degraded_background_supervisors(self)
    }

    fn poll_background_supervisors(&self) -> bool {
        AppRuntime::poll_background_supervisors(self)
    }

    fn trigger_mark_hidden(&self) {
        if let Ok(mut sm) = self.trigger_sm.lock() {
            sm.mark_hidden();
        }
    }

    fn trigger_mark_shown(&self) {
        if let Ok(mut sm) = self.trigger_sm.lock() {
            sm.mark_shown();
        }
    }

    fn trigger_mark_interacted(&self) {
        if let Ok(mut sm) = self.trigger_sm.lock() {
            sm.mark_interacted();
        }
    }

    fn trigger_hold_watch_state(&self) -> (bool, Option<u64>) {
        self.trigger_sm
            .lock()
            .map(|sm| {
                (
                    sm.needs_modifier_polling(),
                    sm.active_session().map(|id| id.raw()),
                )
            })
            .unwrap_or((false, None))
    }

    fn trigger_active_session(&self) -> Option<u64> {
        self.trigger_sm
            .lock()
            .ok()
            .and_then(|sm| sm.active_session().map(|id| id.raw()))
    }

    fn trigger_disarm_hold_session(&self) {
        if let Ok(mut sm) = self.trigger_sm.lock() {
            sm.disarm_hold_session();
        }
    }

    fn poll_hotkey_tick(
        &self,
        panel_visible: bool,
    ) -> (Option<HotkeyEventKind>, HotkeyTriggerDecision) {
        let (ev, outcome) = AppRuntime::handle_hotkey_tick(self, panel_visible);
        let decision = match outcome {
            cbx_platform_shared::TriggerOutcome::None => HotkeyTriggerDecision::None,
            cbx_platform_shared::TriggerOutcome::Show => HotkeyTriggerDecision::Show,
            cbx_platform_shared::TriggerOutcome::Hide => HotkeyTriggerDecision::Hide,
        };
        (ev, decision)
    }

    fn trigger_on_hotkey_release(
        &self,
        session: u64,
        mode: HotkeyTriggerMode,
        main_key_held: bool,
        modifier_held: bool,
        hold_threshold_ms: u64,
        occurred_at: Instant,
    ) -> HotkeyTriggerDecision {
        let outcome = self
            .trigger_sm
            .lock()
            .map(|mut sm| {
                let Some(live_session) = sm.active_session().filter(|id| id.raw() == session)
                else {
                    return cbx_platform_shared::TriggerOutcome::None;
                };
                sm.on_hotkey_release_event(
                    live_session,
                    mode,
                    main_key_held,
                    modifier_held,
                    hold_threshold_ms,
                    occurred_at,
                )
            })
            .unwrap_or(cbx_platform_shared::TriggerOutcome::None);
        match outcome {
            cbx_platform_shared::TriggerOutcome::None => HotkeyTriggerDecision::None,
            cbx_platform_shared::TriggerOutcome::Show => HotkeyTriggerDecision::Show,
            cbx_platform_shared::TriggerOutcome::Hide => HotkeyTriggerDecision::Hide,
        }
    }
}
