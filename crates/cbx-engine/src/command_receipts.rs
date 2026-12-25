//! Bounded in-process command receipt cache and projection-rebuild health tracker for
//! [`crate::engine::CoreEngine`].

use std::collections::{HashMap, VecDeque};

use cbx_domain::{
    BatchDeleteOutcome, BatchRestoreOutcome, ClipItemId, CommandId, DeleteItemSummary,
    ProjectionHealth, ProjectionPendingKind, SyncApplyReceipt, VaultEntryId, WriteOutcome,
};

/// Upper bound on in-process deduplicated command receipts kept in memory.
pub const MAX_COMMAND_RECEIPTS: usize = 1024;

/// Maximum consecutive projection-rebuild failures before marking projection health degraded.
pub const MAX_PROJECTION_REBUILD_RETRIES: u32 = 3;

/// Cached terminal receipt kinds for bounded in-process idempotency.
#[derive(Debug, Clone)]
pub(crate) enum StoredCommandReceipt {
    DeleteItem(WriteOutcome<DeleteItemSummary>),
    CreateText(WriteOutcome<ClipItemId>),
    UpdateItemText(WriteOutcome<ClipItemId>),
    PinItem(WriteOutcome<Option<i64>>),
    BatchDelete(WriteOutcome<BatchDeleteOutcome>),
    RestoreBatch(WriteOutcome<BatchRestoreOutcome>),
    CreateVault(WriteOutcome<VaultEntryId>),
    UpdateVault(WriteOutcome<()>),
    DeleteVault(WriteOutcome<()>),
    SyncApply(WriteOutcome<SyncApplyReceipt>),
}

/// Bounded FIFO map storing recent command receipts so duplicate submissions of the same
/// [`CommandId`] within a process return the original receipt without re-executing mutations.
#[derive(Debug, Default)]
pub(crate) struct CommandReceiptStore {
    order: VecDeque<CommandId>,
    entries: HashMap<CommandId, StoredCommandReceipt>,
}

impl CommandReceiptStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) fn get(&self, id: CommandId) -> Option<&StoredCommandReceipt> {
        self.entries.get(&id)
    }

    pub(crate) fn record(&mut self, id: CommandId, receipt: StoredCommandReceipt) {
        if let std::collections::hash_map::Entry::Occupied(mut occupied) = self.entries.entry(id) {
            occupied.insert(receipt);
            return;
        }
        while self.entries.len() >= MAX_COMMAND_RECEIPTS {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(id);
        self.entries.insert(id, receipt);
    }

    /// Drops cached receipts when switching to a different authoritative dataset.
    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
    }
}

/// Tracks whether derived read projections fell behind an already-committed SQLite transaction
/// and prevents infinite rebuild loops by entering a diagnosable degraded state after repeated
/// failures.
#[derive(Debug, Default)]
pub(crate) struct ProjectionRebuildTracker {
    pending_rebuild: bool,
    consecutive_failures: u32,
    degraded: bool,
    last_pending_kind: Option<ProjectionPendingKind>,
    last_error: Option<String>,
}

impl ProjectionRebuildTracker {
    pub(crate) fn mark_pending(&mut self, kind: ProjectionPendingKind, error: impl Into<String>) {
        self.pending_rebuild = true;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= MAX_PROJECTION_REBUILD_RETRIES {
            self.degraded = true;
        }
        self.last_pending_kind = Some(kind);
        self.last_error = Some(error.into());
    }

    pub(crate) fn record_rebuild_success(&mut self) {
        self.pending_rebuild = false;
        self.consecutive_failures = 0;
        self.degraded = false;
        self.last_pending_kind = None;
        self.last_error = None;
    }

    pub(crate) fn record_rebuild_failure(&mut self, error: impl Into<String>) {
        self.pending_rebuild = true;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= MAX_PROJECTION_REBUILD_RETRIES {
            self.degraded = true;
        }
        self.last_error = Some(error.into());
    }

    pub(crate) fn health(&self) -> ProjectionHealth {
        ProjectionHealth {
            pending_rebuild: self.pending_rebuild,
            consecutive_failures: self.consecutive_failures,
            degraded: self.degraded,
            last_pending_kind: self.last_pending_kind,
            last_error: self.last_error.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbx_domain::{ClipItemId, DataRevision, DeleteItemSummary, ProjectionRevision};

    #[test]
    fn property_command_receipt_store_stays_strictly_bounded_at_1024_entries() {
        let mut store = CommandReceiptStore::new();
        for i in 1..=(MAX_COMMAND_RECEIPTS as u64 + 250) {
            let cid = CommandId(i);
            store.record(
                cid,
                StoredCommandReceipt::DeleteItem(WriteOutcome::Committed {
                    command_id: cid,
                    data_revision: DataRevision(i),
                    projection_revision: ProjectionRevision(i),
                    cleanup_warning: None,
                    value: DeleteItemSummary {
                        deleted_id: ClipItemId(i as i64),
                        was_top_pinned: false,
                    },
                }),
            );
            assert!(store.len() <= MAX_COMMAND_RECEIPTS);
        }
        assert_eq!(store.len(), MAX_COMMAND_RECEIPTS);
        assert!(store.get(CommandId(1)).is_none());
        assert!(
            store
                .get(CommandId(MAX_COMMAND_RECEIPTS as u64 + 250))
                .is_some()
        );
    }

    #[test]
    fn counterexample_projection_tracker_enters_degraded_after_retry_limit_and_clears_on_recovery()
    {
        let mut tracker = ProjectionRebuildTracker::default();
        tracker.mark_pending(ProjectionPendingKind::TagsAndEviction, "err-1");
        assert!(tracker.health().pending_rebuild);
        assert!(!tracker.health().degraded);

        tracker.record_rebuild_failure("err-2");
        assert!(!tracker.health().degraded);

        tracker.record_rebuild_failure("err-3");
        let degraded = tracker.health();
        assert!(degraded.degraded);
        assert_eq!(
            degraded.consecutive_failures,
            MAX_PROJECTION_REBUILD_RETRIES
        );

        tracker.record_rebuild_success();
        let healthy = tracker.health();
        assert!(!healthy.pending_rebuild);
        assert!(!healthy.degraded);
        assert_eq!(healthy.consecutive_failures, 0);
    }
}
