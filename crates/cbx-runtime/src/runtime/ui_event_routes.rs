//! Single exhaustive routing table for [`UiEvent`]. Every variant maps to exactly one
//! [`UiEventRoute`] here, so adding a variant forces an explicit routing decision at compile time.

use super::UiEvent;

/// Where the shell event pump sends a [`UiEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEventRoute {
    /// Tear down the process (shutdown or relaunch).
    Shutdown,
    /// Route to `handle_worker_ui_events` (daemon-pushed worker lifecycle).
    Worker,
    /// Trigger a quick-paste slot from the CLI.
    CliQuickPasteSlot(u8),
    /// Toggle the panel from the CLI.
    CliTogglePanel,
    /// Show the panel because another instance was activated.
    CliActivateExistingInstance,
    /// Refresh history-dependent chrome.
    RefreshHistory,
    /// Refresh configuration-dependent chrome.
    RefreshConfig,
    /// Refresh update status chrome.
    RefreshUpdate,
    /// Refresh toast chrome.
    RefreshToast,
}

/// Maps every [`UiEvent`] variant to its single shell route (exhaustive match: no wildcard arm).
pub const fn classify_ui_event(ev: UiEvent) -> UiEventRoute {
    match ev {
        UiEvent::ShutdownAndRelaunch | UiEvent::WorkerShutdown => UiEventRoute::Shutdown,
        UiEvent::HistoryUpdated => UiEventRoute::RefreshHistory,
        UiEvent::ConfigUpdated => UiEventRoute::RefreshConfig,
        UiEvent::UpdateStateChanged => UiEventRoute::RefreshUpdate,
        UiEvent::ToastUpdated => UiEventRoute::RefreshToast,
        UiEvent::ActivateExistingInstance => UiEventRoute::CliActivateExistingInstance,
        UiEvent::TogglePanelFromCli => UiEventRoute::CliTogglePanel,
        UiEvent::QuickPasteSlotFromCli(slot) => UiEventRoute::CliQuickPasteSlot(slot),
        UiEvent::WorkerShowPanel
        | UiEvent::WorkerTogglePanel
        | UiEvent::WorkerTogglePanelReleased
        | UiEvent::WorkerToggleCompact
        | UiEvent::WorkerAdvancePasteQueue
        | UiEvent::WorkerQueueClipCaptured(_)
        | UiEvent::WorkerHotkeyIssueUpdated
        | UiEvent::WorkerOpenSettings(_)
        | UiEvent::WorkerHistoryReload
        | UiEvent::WorkerPausedChanged(_)
        | UiEvent::WorkerIgnoreNextCopyChanged(_)
        | UiEvent::WorkerVaultLocked => UiEventRoute::Worker,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::UiEvent;
    use cbx_domain::ClipItemId;

    #[test]
    fn every_ui_event_variant_has_one_explicit_route() {
        let cases: &[(UiEvent, UiEventRoute)] = &[
            (UiEvent::HistoryUpdated, UiEventRoute::RefreshHistory),
            (UiEvent::ConfigUpdated, UiEventRoute::RefreshConfig),
            (UiEvent::UpdateStateChanged, UiEventRoute::RefreshUpdate),
            (UiEvent::ToastUpdated, UiEventRoute::RefreshToast),
            (
                UiEvent::ActivateExistingInstance,
                UiEventRoute::CliActivateExistingInstance,
            ),
            (UiEvent::TogglePanelFromCli, UiEventRoute::CliTogglePanel),
            (
                UiEvent::QuickPasteSlotFromCli(3),
                UiEventRoute::CliQuickPasteSlot(3),
            ),
            (UiEvent::ShutdownAndRelaunch, UiEventRoute::Shutdown),
            (UiEvent::WorkerShutdown, UiEventRoute::Shutdown),
            (UiEvent::WorkerShowPanel, UiEventRoute::Worker),
            (UiEvent::WorkerTogglePanel, UiEventRoute::Worker),
            (UiEvent::WorkerTogglePanelReleased, UiEventRoute::Worker),
            (UiEvent::WorkerToggleCompact, UiEventRoute::Worker),
            (UiEvent::WorkerAdvancePasteQueue, UiEventRoute::Worker),
            (
                UiEvent::WorkerQueueClipCaptured(ClipItemId(7)),
                UiEventRoute::Worker,
            ),
            (UiEvent::WorkerHotkeyIssueUpdated, UiEventRoute::Worker),
            (UiEvent::WorkerOpenSettings(None), UiEventRoute::Worker),
            (UiEvent::WorkerHistoryReload, UiEventRoute::Worker),
            (UiEvent::WorkerPausedChanged(true), UiEventRoute::Worker),
            (
                UiEvent::WorkerIgnoreNextCopyChanged(false),
                UiEventRoute::Worker,
            ),
            (UiEvent::WorkerVaultLocked, UiEventRoute::Worker),
        ];
        assert_eq!(cases.len(), 21, "all UiEvent variants must be classified");
        for (event, expected) in cases {
            assert_eq!(classify_ui_event(*event), *expected, "{event:?}");
        }
    }
}
