//! Single-writer transaction receipt contracts, command identifiers, optimistic preconditions,
//! and projection-rebuild health types.
//!
//! Every write operation distinguishes pre-admission rejection, confirmed rollback, committed
//! write with complete projection, committed write with pending read-model rebuild, and unknown
//! transport outcomes so callers never retry a committed mutation or report rollback as success.

use std::sync::atomic::{AtomicU64, Ordering};

use crate::{
    ClipItemId, DataRevision, DatasetEpoch, DeletedClipSnapshot, GroupId, ProjectionRevision,
    UndoCaptureBudget, VaultEntryDraft, VaultEntryId, VaultEpoch,
};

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
    /// Optional `cleanup_warning` surfaces non-fatal post-commit blob GC deferrals without
    /// misreporting the committed transaction as rolled back.
    Committed {
        command_id: CommandId,
        data_revision: DataRevision,
        projection_revision: ProjectionRevision,
        cleanup_warning: Option<String>,
        value: T,
    },
    /// Authoritative transaction committed, but updating derived read projections failed and
    /// requires read-model rebuild only (never replaying the write).
    CommittedProjectionPending {
        command_id: CommandId,
        data_revision: DataRevision,
        pending: ProjectionPendingKind,
        error: String,
        cleanup_warning: Option<String>,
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

    /// Returns any non-fatal post-commit cleanup warning attached to a committed receipt.
    pub fn cleanup_warning(&self) -> Option<&str> {
        match self {
            Self::Committed {
                cleanup_warning, ..
            }
            | Self::CommittedProjectionPending {
                cleanup_warning, ..
            } => cleanup_warning.as_deref(),
            Self::Rejected { .. } | Self::NotCommitted { .. } | Self::UnknownOutcome { .. } => None,
        }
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

    /// Maps the committed payload type while preserving command identity, revisions, warnings, and
    /// all non-committed terminal variants intact.
    pub fn map_value<U>(self, f: impl FnOnce(T) -> U) -> WriteOutcome<U> {
        match self {
            Self::Committed {
                command_id,
                data_revision,
                projection_revision,
                cleanup_warning,
                value,
            } => WriteOutcome::Committed {
                command_id,
                data_revision,
                projection_revision,
                cleanup_warning,
                value: f(value),
            },
            Self::CommittedProjectionPending {
                command_id,
                data_revision,
                pending,
                error,
                cleanup_warning,
                value,
            } => WriteOutcome::CommittedProjectionPending {
                command_id,
                data_revision,
                pending,
                error,
                cleanup_warning,
                value: f(value),
            },
            Self::Rejected { command_id, reason } => WriteOutcome::Rejected { command_id, reason },
            Self::NotCommitted { command_id, reason } => {
                WriteOutcome::NotCommitted { command_id, reason }
            }
            Self::UnknownOutcome { command_id, reason } => {
                WriteOutcome::UnknownOutcome { command_id, reason }
            }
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

/// Checked text-item creation command with bounded in-process `command_id` deduplication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateTextCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub text: String,
    pub alias: String,
    pub group_id: Option<GroupId>,
}

impl CreateTextCommand {
    pub fn new(
        text: impl Into<String>,
        alias: impl Into<String>,
        group_id: Option<GroupId>,
    ) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            text: text.into(),
            alias: alias.into(),
            group_id,
        }
    }

    pub const fn with_dataset_epoch(mut self, epoch: DatasetEpoch) -> Self {
        self.expected_dataset_epoch = Some(epoch);
        self
    }
}

/// Checked clip text update command carrying optional optimistic `updated_at_ms` conflict detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateItemTextCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub id: ClipItemId,
    pub expected_updated_at_ms: Option<i64>,
    pub new_text: String,
}

impl UpdateItemTextCommand {
    pub fn new(id: ClipItemId, new_text: impl Into<String>) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            id,
            expected_updated_at_ms: None,
            new_text: new_text.into(),
        }
    }

    pub const fn with_dataset_epoch(mut self, epoch: DatasetEpoch) -> Self {
        self.expected_dataset_epoch = Some(epoch);
        self
    }

    pub const fn with_expected_updated_at_ms(mut self, updated_at_ms: i64) -> Self {
        self.expected_updated_at_ms = Some(updated_at_ms);
        self
    }
}

/// Checked pin / unpin command for a single clip item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinItemCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub id: ClipItemId,
    pub pin: bool,
}

impl PinItemCommand {
    pub fn new(id: ClipItemId, pin: bool) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            id,
            pin,
        }
    }

    pub const fn with_dataset_epoch(mut self, epoch: DatasetEpoch) -> Self {
        self.expected_dataset_epoch = Some(epoch);
        self
    }
}

/// Atomic single-transaction batch deletion command with optional bounded undo snapshot capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchDeleteCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub ids: Vec<ClipItemId>,
    pub undo_budget: Option<UndoCaptureBudget>,
}

impl BatchDeleteCommand {
    pub fn new(ids: Vec<ClipItemId>, undo_budget: Option<UndoCaptureBudget>) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            ids,
            undo_budget,
        }
    }

    pub const fn with_dataset_epoch(mut self, epoch: DatasetEpoch) -> Self {
        self.expected_dataset_epoch = Some(epoch);
        self
    }
}

/// Checked undo restoration command guarded against dataset switches and newer modifications.
#[derive(Debug, Clone)]
pub struct RestoreDeletedBatchCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub snapshots: Vec<DeletedClipSnapshot>,
}

impl RestoreDeletedBatchCommand {
    pub fn new(snapshots: Vec<DeletedClipSnapshot>) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            snapshots,
        }
    }

    pub const fn with_dataset_epoch(mut self, epoch: DatasetEpoch) -> Self {
        self.expected_dataset_epoch = Some(epoch);
        self
    }
}

/// Checked vault entry creation command carrying dataset and vault authorization epochs.
#[derive(Debug, Clone)]
pub struct CreateVaultEntryCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub expected_vault_epoch: Option<VaultEpoch>,
    pub draft: VaultEntryDraft,
}

impl CreateVaultEntryCommand {
    pub fn new(draft: VaultEntryDraft) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            expected_vault_epoch: None,
            draft,
        }
    }

    pub const fn with_epochs(mut self, dataset: DatasetEpoch, vault: VaultEpoch) -> Self {
        self.expected_dataset_epoch = Some(dataset);
        self.expected_vault_epoch = Some(vault);
        self
    }
}

/// Checked vault entry update command carrying dataset/vault epochs and optional row version.
#[derive(Debug, Clone)]
pub struct UpdateVaultEntryCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub expected_vault_epoch: Option<VaultEpoch>,
    pub expected_updated_at_ms: Option<i64>,
    pub id: VaultEntryId,
    pub draft: VaultEntryDraft,
}

impl UpdateVaultEntryCommand {
    pub fn new(id: VaultEntryId, draft: VaultEntryDraft) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            expected_vault_epoch: None,
            expected_updated_at_ms: None,
            id,
            draft,
        }
    }

    pub const fn with_epochs(mut self, dataset: DatasetEpoch, vault: VaultEpoch) -> Self {
        self.expected_dataset_epoch = Some(dataset);
        self.expected_vault_epoch = Some(vault);
        self
    }

    pub const fn with_expected_updated_at_ms(mut self, updated_at_ms: i64) -> Self {
        self.expected_updated_at_ms = Some(updated_at_ms);
        self
    }
}

/// Checked vault entry deletion command carrying dataset and vault authorization epochs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeleteVaultEntryCommand {
    pub command_id: CommandId,
    pub expected_dataset_epoch: Option<DatasetEpoch>,
    pub expected_vault_epoch: Option<VaultEpoch>,
    pub id: VaultEntryId,
}

impl DeleteVaultEntryCommand {
    pub fn new(id: VaultEntryId) -> Self {
        Self {
            command_id: CommandId::next(),
            expected_dataset_epoch: None,
            expected_vault_epoch: None,
            id,
        }
    }

    pub const fn with_epochs(mut self, dataset: DatasetEpoch, vault: VaultEpoch) -> Self {
        self.expected_dataset_epoch = Some(dataset);
        self.expected_vault_epoch = Some(vault);
        self
    }
}

/// Explicit per-batch receipt for multi-batch imports so a failure on batch `N` preserves batch
/// `0..N-1` commitments without ever replaying earlier batches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchCommitStepReceipt<T> {
    pub batch_index: usize,
    pub committed_batches: usize,
    pub outcome: WriteOutcome<T>,
}

/// Per-event disposition inside a synchronized remote batch so business partial failures,
/// idempotent skips, and trailing unexecuted events are strictly separated from projection lag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEventApplyStatus {
    /// Event produced a new or updated local record, tombstone, or group state change.
    Applied,
    /// Event was already present or causally superseded; confirmed idempotently skipped.
    SkippedIdempotent,
    /// Event failed validation or storage persistence; execution halted at this gap.
    Failed { reason: String },
    /// Event followed a failed event and was not executed so watermarks never cross a gap.
    NotExecuted,
}

/// Per-event audit record for one event submitted to remote sync batch application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncEventApplyOutcome {
    pub index: usize,
    pub sync_uuid: String,
    pub status: SyncEventApplyStatus,
}

/// Partitioned receipt returned after applying one batch of remote synchronization operations.
///
/// Tracks mutually exclusive counts across applied, idempotently skipped, failed, and
/// not-executed events plus `contiguous_confirmed_len`: peer watermarks may advance only when
/// `all_confirmed()` holds (`failed_ops == 0 && not_executed_ops == 0`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncApplyReceipt {
    pub applied_ops: usize,
    pub skipped_ops: usize,
    pub failed_ops: usize,
    pub not_executed_ops: usize,
    pub contiguous_confirmed_len: usize,
    pub items: Vec<SyncEventApplyOutcome>,
}

impl SyncApplyReceipt {
    /// Builds a validated summary receipt from per-event outcomes in submission order.
    pub fn from_items(items: Vec<SyncEventApplyOutcome>) -> Self {
        let mut applied_ops = 0usize;
        let mut skipped_ops = 0usize;
        let mut failed_ops = 0usize;
        let mut not_executed_ops = 0usize;
        let mut contiguous_confirmed_len = 0usize;
        let mut saw_gap = false;

        for item in &items {
            match item.status {
                SyncEventApplyStatus::Applied => {
                    applied_ops += 1;
                    if !saw_gap {
                        contiguous_confirmed_len += 1;
                    }
                }
                SyncEventApplyStatus::SkippedIdempotent => {
                    skipped_ops += 1;
                    if !saw_gap {
                        contiguous_confirmed_len += 1;
                    }
                }
                SyncEventApplyStatus::Failed { .. } => {
                    failed_ops += 1;
                    saw_gap = true;
                }
                SyncEventApplyStatus::NotExecuted => {
                    not_executed_ops += 1;
                    saw_gap = true;
                }
            }
        }

        Self {
            applied_ops,
            skipped_ops,
            failed_ops,
            not_executed_ops,
            contiguous_confirmed_len,
            items,
        }
    }

    /// Returns `true` when at least one event failed validation or persistence.
    pub const fn has_failures(&self) -> bool {
        self.failed_ops > 0
    }

    /// Returns `true` iff every submitted event was confirmed (`Applied` or `SkippedIdempotent`)
    /// with zero failed or unexecuted suffix, making it safe to advance the peer watermark.
    pub const fn all_confirmed(&self) -> bool {
        self.failed_ops == 0 && self.not_executed_ops == 0
    }

    /// Total events accounted for across all mutually exclusive status buckets.
    pub const fn total_accounted(&self) -> usize {
        self.applied_ops + self.skipped_ops + self.failed_ops + self.not_executed_ops
    }
}
