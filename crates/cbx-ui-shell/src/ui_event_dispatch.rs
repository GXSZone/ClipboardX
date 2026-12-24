//! Shell-side routing of drained [`UiEvent`] batches through the exhaustive [`UiEventRoute`] table.
//!
//! Keeping the match here (instead of ad-hoc `contains` checks) means a newly added [`UiEvent`]
//! variant fails to compile in [`cbx_runtime::runtime::classify_ui_event`] until it has an explicit route.

use gpui_kit::App;

use super::effect_executor::handle_worker_ui_events;
use super::{ShellController, is_panel_visible_on_target_monitor};
use cbx_ipc::host::UiEvent;
use cbx_runtime::runtime::{UiEventRoute, classify_ui_event};

/// Coalesced refresh flags produced by draining one UI event batch.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct UiEventDispatchOutcome {
    pub(super) config_changed: bool,
    pub(super) history_changed: bool,
    pub(super) update_changed: bool,
    pub(super) toast_changed: bool,
    pub(super) shutdown_requested: bool,
}

/// Routes every drained [`UiEvent`] to its single shell side effect and returns coalesced flags.
pub(super) fn dispatch_ui_events(
    shell: &mut ShellController,
    updates: &[UiEvent],
    follow_cursor_monitor: bool,
    cx: &mut App,
) -> UiEventDispatchOutcome {
    let mut outcome = UiEventDispatchOutcome::default();
    let mut worker_state_changed = false;
    let mut cli_toggle_panel = false;
    let mut cli_activate_existing = false;
    for ev in updates {
        match classify_ui_event(*ev) {
            UiEventRoute::Shutdown => {
                shell.shutdown_and_quit(cx);
                outcome.shutdown_requested = true;
                return outcome;
            }
            UiEventRoute::Worker => {
                worker_state_changed |= handle_worker_ui_events(shell, &[*ev], cx);
            }
            UiEventRoute::CliQuickPasteSlot(slot) => shell.trigger_quick_paste_slot(slot, cx),
            UiEventRoute::CliTogglePanel => cli_toggle_panel = true,
            UiEventRoute::CliActivateExistingInstance => cli_activate_existing = true,
            UiEventRoute::RefreshHistory => outcome.history_changed = true,
            UiEventRoute::RefreshConfig => outcome.config_changed = true,
            UiEventRoute::RefreshUpdate => outcome.update_changed = true,
            UiEventRoute::RefreshToast => outcome.toast_changed = true,
        }
    }
    outcome.history_changed |= worker_state_changed;
    if cli_toggle_panel {
        if is_panel_visible_on_target_monitor(shell, follow_cursor_monitor, cx) {
            shell.dismiss_panel_explicitly(360, cx);
        } else {
            shell.show_panel(cx);
        }
    } else if cli_activate_existing {
        shell.show_panel(cx);
    }
    outcome
}
