//! Single exhaustive routing table for [`UiEvent`]. Every variant maps to exactly one
//! [`UiEventRoute`] here, so adding a variant forces an explicit routing decision at compile time.

use cbx_ipc::host::UiEvent;

/// Where the shell event pump sends a [`UiEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEventRoute {
    /// Tear down the process (shutdown or relaunch).
    Shutdown,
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
        UiEvent::ShutdownAndRelaunch => UiEventRoute::Shutdown,
        UiEvent::HistoryUpdated => UiEventRoute::RefreshHistory,
        UiEvent::ConfigUpdated => UiEventRoute::RefreshConfig,
        UiEvent::UpdateStateChanged => UiEventRoute::RefreshUpdate,
        UiEvent::ToastUpdated => UiEventRoute::RefreshToast,
        UiEvent::ActivateExistingInstance => UiEventRoute::CliActivateExistingInstance,
        UiEvent::TogglePanelFromCli => UiEventRoute::CliTogglePanel,
        UiEvent::QuickPasteSlotFromCli(slot) => UiEventRoute::CliQuickPasteSlot(slot),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        ];
        assert_eq!(cases.len(), 8, "all UiEvent variants must be classified");
        for (event, expected) in cases {
            assert_eq!(classify_ui_event(*event), *expected, "{event:?}");
        }
    }
}
