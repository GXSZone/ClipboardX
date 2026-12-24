//! Events the host posts to the UI loop.
use cbx_domain::{ClipItemId, SettingsTab};

/// Events sent from background listeners, engine snapshots, or settings to the GPUI UI loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiEvent {
    HistoryUpdated,
    ConfigUpdated,
    UpdateStateChanged,
    ToastUpdated,
    ActivateExistingInstance,
    TogglePanelFromCli,
    QuickPasteSlotFromCli(u8),
    ShutdownAndRelaunch,
    WorkerShowPanel,
    WorkerTogglePanel,
    WorkerTogglePanelReleased,
    WorkerToggleCompact,
    WorkerAdvancePasteQueue,
    WorkerQueueClipCaptured(ClipItemId),
    WorkerHotkeyIssueUpdated,
    WorkerOpenSettings(Option<SettingsTab>),
    WorkerHistoryReload,
    WorkerPausedChanged(bool),
    WorkerIgnoreNextCopyChanged(bool),
    WorkerVaultLocked,
    WorkerShutdown,
}
