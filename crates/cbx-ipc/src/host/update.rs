//! Software update status and commands.
use cbx_domain::{ClipboardXError, SelfUpdateStrategy, UpdateReleaseInfo};

/// UI-facing state of the background and manual update flow.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(UpdateReleaseInfo),
    Downloading(UpdateReleaseInfo),
    /// A verified package is staged and the app can restart into it.
    ReadyToRestart {
        info: UpdateReleaseInfo,
    },
    AppliedPendingRelaunch(String),
    Error(String),
}

impl UpdateStatus {
    /// Returns the active release metadata across `Available`, `Downloading`, and `ReadyToRestart`.
    pub fn release_info(&self) -> Option<&UpdateReleaseInfo> {
        match self {
            Self::Available(info) | Self::Downloading(info) | Self::ReadyToRestart { info } => {
                Some(info)
            }
            _ => None,
        }
    }

    /// Returns whether an actionable update should surface subtle indicators in the UI.
    pub fn has_actionable_update(&self) -> bool {
        matches!(
            self,
            Self::Available(_) | Self::Downloading(_) | Self::ReadyToRestart { .. }
        )
    }
}

/// Update checks, downloads, staging and release-page actions.
pub trait UpdatePort {
    /// Current update state.
    fn update_status(&self) -> UpdateStatus;
    /// Whether a verified package is staged for restart.
    fn has_ready_update(&self) -> bool;
    /// Whether the user dismissed the update banner for this session.
    fn is_update_banner_dismissed(&self) -> bool;
    /// How this installation applies updates (in-app, package manager, manual download).
    fn self_update_strategy(&self) -> SelfUpdateStrategy;
    /// Starts a manual update check; progress arrives as update-state events.
    fn check_updates_manual(&self);
    /// Starts downloading and verifying `info`; progress arrives as update-state events.
    fn download_update_async(&self, info: UpdateReleaseInfo);
    /// Applies the staged package and hands off to the new process. `Ok(true)` means the
    /// handoff started and the current process should exit.
    fn apply_staged_update_and_handoff(&self) -> Result<bool, ClipboardXError>;
    /// Stops surfacing `version` as an available update.
    fn ignore_update_version(&self, version: &str);
    /// Opens the release page in the default browser; returns whether it launched.
    fn open_external_release_page(&self, release_url: &str) -> bool;
}
