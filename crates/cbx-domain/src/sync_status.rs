//! WebDAV synchronization run reports and the persisted status shown in the UI.
use serde::{Deserialize, Serialize};

/// Summary metrics emitted by a single synchronization cycle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncRunReport {
    pub pushed_events: usize,
    pub pulled_events: usize,
    pub pushed_blobs: usize,
    pub pulled_blobs: usize,
}
/// Direction of a single synchronization run so write-debounced uploads can execute lightweight
/// `PushOnly` transfers without issuing `PROPFIND`/peer pulls, while summon/periodic checks run
/// 1-RTT `PullOnly` probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SyncDirection {
    /// Push local changes (if any) and pull remote peer updates.
    #[default]
    Bidirectional,
    /// Push local incremental batches only; skip `PROPFIND` and all peer downloads.
    PushOnly,
    /// Pull remote peer updates only via 1-RTT `PROPFIND` fingerprint diffing.
    PullOnly,
}
/// Sanitized snapshot of the most recent E2EE WebDAV synchronization run.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WebDavSyncStatusRecord {
    pub last_attempt_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_success_at_ms: Option<i64>,
    pub pushed_events: usize,
    pub pulled_events: usize,
    pub pushed_blobs: usize,
    pub pulled_blobs: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_limited_until_ms: Option<i64>,
    #[serde(default)]
    pub trigger: WebDavSyncTrigger,
}
/// Origin that initiated a recorded E2EE WebDAV synchronization attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebDavSyncTrigger {
    #[default]
    Manual,
    AutoPeriodic,
    AutoMutation,
    PanelSummon,
}
