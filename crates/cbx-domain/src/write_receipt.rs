//! Single-writer transaction receipt contracts, command identifiers, optimistic preconditions,
//! and projection-rebuild health types.
//!
//! Every write operation distinguishes pre-admission rejection, confirmed rollback, committed
//! write with complete projection, committed write with pending read-model rebuild, and unknown
//! transport outcomes so callers never retry a committed mutation or report rollback as success.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::{ClipItemId, DataRevision, DatasetEpoch, ProjectionRevision};

static NEXT_COMMAND_ID: AtomicU64 = AtomicU64::new(1);

/// Monotonic in-process identifier for a write command, used for bounded receipt deduplication.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct CommandId(pub u64);

impl CommandId {
    /// Allocates a new process-unique [`CommandId`].
    pub fn next() -> Self {
        Self(NEXT_COMMAND_ID.fetch_add(1, Ordering::Relaxed))
    }
}

/// Explicit reason a write command was rejected before mutating authoritative storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteRejectReason {
    InvalidArgument(String),
    Unauthorized,
    NotFound,
    VersionConflict {
        expected_updated_at_ms: i64,
        actual_updated_at_ms: i64,
    },
    DatasetEpochMismatch {
        expected: DatasetEpoch,
        actual: DatasetEpoch,
    },
    QueueBusy {
        retry_after_ms: u64,
    },
    EngineClosed,
}

impl WriteRejectReason {
    /// Returns a concise, stable diagnostic description suitable for logs and UI feedback.
    pub fn description(&self) -> String {
        match self {
            Self::InvalidArgument(msg) => format!("invalid argument: {msg}"),
            Self::Unauthorized => "operation not authorized".to_owned(),
            Self::NotFound => "item no longer exists".to_owned(),
            Self::VersionConflict {
                expected_updated_at_ms,
                actual_updated_at_ms,
            } => format!(
                "version conflict (expected {expected_updated_at_ms}, actual {actual_updated_at_ms})"
            ),
            Self::DatasetEpochMismatch { expected, actual } => {
                format!(
                    "dataset epoch changed (expected {}, actual {})",
                    expected.0, actual.0
                )
            }
            Self::QueueBusy { retry_after_ms } => {
                format!("write queue busy; retry after {retry_after_ms}ms")
            }
            Self::EngineClosed => "history engine is closed".to_owned(),
        }
    }
}

/// Identifies which derived read projection failed after an authoritative transaction committed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectionPendingKind {
    Groups,
    TagsAndEviction,
    HotIndexReload,
    PinOrders,
    TotalCount,
    SnapshotPublish,
    VaultRows,
}

/// Five-state terminal receipt contract for single-writer mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteOutcome<T> {
    /// Rejected before modifying authoritative storage (validation, auth, version conflict, busy).
    Rejected {
        command_id: CommandId,
        reason: WriteRejectReason,
    },
    /// Attempted inside storage but confirmed rolled back or not applied.
    NotCommitted {
        command_id: CommandId,
        reason: String,
    },
    /// Authoritative transaction committed and all required read projections cover `data_revision`.
    Committed {
        command_id: CommandId,
        data_revision: DataRevision,
        projection_revision: ProjectionRevision,
        value: T,
    },
    /// Authoritative transaction committed, but updating derived read projections failed and
    /// requires read-model rebuild only (never replaying the write).
    CommittedProjectionPending {
        command_id: CommandId,
        data_revision: DataRevision,
        pending: ProjectionPendingKind,
        error: String,
        value: T,
    },
    /// Transport disconnect or crash prevented confirming whether the transaction committed;
    /// callers must inspect authoritative business facts rather than blindly replaying.
    UnknownOutcome {
        command_id: CommandId,
        reason: String,
    },
}

impl<T> WriteOutcome<T> {
    /// Returns the originating [`CommandId`].
    pub const fn command_id(&self) -> CommandId {
        match self {
            Self::Rejected { command_id, .. }
            | Self::NotCommitted { command_id, .. }
            | Self::Committed { command_id, .. }
            | Self::CommittedProjectionPending { command_id, .. }
            | Self::UnknownOutcome { command_id, .. } => *command_id,
        }
    }

    /// Returns `true` when the authoritative transaction is confirmed committed.
    pub const fn is_committed(&self) -> bool {
        matches!(
            self,
            Self::Committed { .. } | Self::CommittedProjectionPending { .. }
        )
    }

    /// Returns `true` when the write committed but derived projections still need rebuilding.
    pub const fn needs_projection_rebuild(&self) -> bool {
        matches!(self, Self::CommittedProjectionPending { .. })
    }

    /// Returns `true` when the outcome could not be confirmed and requires fact reconciliation.
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::UnknownOutcome { .. })
    }

    /// Borrows the committed payload when the transaction committed.
    pub const fn value(&self) -> Option<&T> {
        match self {
            Self::Committed { value, .. } | Self::CommittedProjectionPending { value, .. } => {
                Some(value)
            }
            Self::Rejected { .. } | Self::NotCommitted { .. } | Self::UnknownOutcome { .. } => None,
        }
    }

    /// Consumes the outcome and returns the committed payload when the transaction committed.
    pub fn into_value(self) -> Option<T> {
        match self {
            Self::Committed { value, .. } | Self::CommittedProjectionPending { value, .. } => {
                Some(value)
            }
            Self::Rejected { .. } | Self::NotCommitted { .. } | Self::UnknownOutcome { .. } => None,
        }
    }
}

/// Checked single-item deletion command with explicit command id and optional preconditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteItemCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub id: ClipItemId,
    pub expected_updated_at_ms: Option<i64>,
}

impl DeleteItemCommand {
    /// Constructs a new command with a freshly allocated [`CommandId`].
    pub fn new(id: ClipItemId) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            id,
            expected_updated_at_ms: None,
        }
    }

    /// Attaches an expected [`DatasetEpoch`] precondition.
    pub const fn with_dataset_epoch(mut self, epoch: DatasetEpoch) -> Self {
        self.expected_dataset_epoch = Some(epoch);
        self
    }

    /// Attaches an optimistic `updated_at` timestamp precondition.
    pub const fn with_expected_updated_at_ms(mut self, updated_at_ms: i64) -> Self {
        self.expected_updated_at_ms = Some(updated_at_ms);
        self
    }
}

/// Committed business facts returned by a single-item deletion command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteItemSummary {
    pub deleted_id: ClipItemId,
    pub was_top_pinned: bool,
}

/// Diagnostic health of the single-writer engine's derived read projections.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProjectionHealth {
    pub pending_rebuild: bool,
    pub consecutive_failures: u32,
    pub degraded: bool,
    pub last_pending_kind: Option<ProjectionPendingKind>,
    pub last_error: Option<String>,
}
