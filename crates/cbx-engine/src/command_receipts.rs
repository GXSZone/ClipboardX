//! Bounded in-process command receipt cache and projection-rebuild health tracker for
//! [`crate::engine::CoreEngine`].
//!
//! Receipts store only compact terminal status summaries for short-lived in-process deduplication
//! (never undo snapshot payloads, raw clipboard bodies, or vault secrets) and do not promise
//! persistent cross-restart exact deduplication.

use std::collections::{HashMap, VecDeque};

use cbx_domain::{
    BatchDeleteSummary, BatchRestoreOutcome, ClipItemId, CommandId, DeleteItemSummary,
    ProjectionHealth, ProjectionPendingKind, SyncApplyReceipt, VaultEntryId, WriteOutcome,
    WriteRejectReason,
};

/// Upper bound on in-process deduplicated command receipts kept in memory.
pub const MAX_COMMAND_RECEIPTS: usize = 1024;

/// Conservative resident byte ceiling (`512 KiB`) across all cached in-process command receipts.
pub const MAX_COMMAND_RECEIPTS_BYTES: usize = 512 * 1024;

/// Maximum consecutive projection-rebuild failures before marking projection health degraded.
pub const MAX_PROJECTION_REBUILD_RETRIES: u32 = 3;

/// Cached compact terminal receipt kinds for bounded in-process idempotency.
///
/// Batch delete receipts record only [`BatchDeleteSummary`] counts and byte totals; undo snapshot
/// payloads are owned separately by the bounded UI undo stack so receipts never retain deleted
/// text, images, or thumbnails past undo expiry or eviction.
#[derive(Debug, Clone)]
pub(crate) enum StoredCommandReceipt {
    DeleteItem(WriteOutcome<DeleteItemSummary>),
    CreateText(WriteOutcome<ClipItemId>),
    UpdateItemText(WriteOutcome<ClipItemId>),
    PinItem(WriteOutcome<Option<i64>>),
    BatchDelete(WriteOutcome<BatchDeleteSummary>),
    RestoreBatch(WriteOutcome<BatchRestoreOutcome>),
    CreateVault(WriteOutcome<VaultEntryId>),
    UpdateVault(WriteOutcome<()>),
    DeleteVault(WriteOutcome<()>),
    SyncApply(WriteOutcome<SyncApplyReceipt>),
}

fn estimated_reject_reason_bytes(reason: &WriteRejectReason) -> usize {
    let base = std::mem::size_of::<WriteRejectReason>();
    match reason {
        WriteRejectReason::InvalidArgument(msg) => base.saturating_add(msg.len()),
        _ => base,
    }
}

fn estimated_write_outcome_bytes<T>(outcome: &WriteOutcome<T>) -> usize {
    let base = std::mem::size_of::<WriteOutcome<T>>();
    match outcome {
        WriteOutcome::Committed {
            cleanup_warning, ..
        } => base.saturating_add(cleanup_warning.as_ref().map_or(0, String::len)),
        WriteOutcome::CommittedProjectionPending {
            error,
            cleanup_warning,
            ..
        } => base
            .saturating_add(error.len())
            .saturating_add(cleanup_warning.as_ref().map_or(0, String::len)),
        WriteOutcome::Rejected { reason, .. } => {
            base.saturating_add(estimated_reject_reason_bytes(reason))
        }
        WriteOutcome::NotCommitted { reason, .. } | WriteOutcome::UnknownOutcome { reason, .. } => {
            base.saturating_add(reason.len())
        }
    }
}

pub(crate) fn estimated_receipt_bytes(receipt: &StoredCommandReceipt) -> usize {
    let entry_overhead = std::mem::size_of::<(CommandId, StoredCommandReceipt, usize)>();
    let payload = match receipt {
        StoredCommandReceipt::DeleteItem(out) => estimated_write_outcome_bytes(out),
        StoredCommandReceipt::CreateText(out) | StoredCommandReceipt::UpdateItemText(out) => {
            estimated_write_outcome_bytes(out)
        }
        StoredCommandReceipt::PinItem(out) => estimated_write_outcome_bytes(out),
        StoredCommandReceipt::BatchDelete(out) => estimated_write_outcome_bytes(out),
        StoredCommandReceipt::RestoreBatch(out) => {
            let extra = out.value().map_or(0, |v| {
                v.items.iter().fold(0usize, |acc, item| {
                    let reason_len = match &item.status {
                        cbx_domain::RestoreItemStatus::Failed { reason } => reason.len(),
                        _ => 0,
                    };
                    acc.saturating_add(std::mem::size_of_val(item))
                        .saturating_add(item.content_hash.len())
                        .saturating_add(reason_len)
                })
            });
            estimated_write_outcome_bytes(out).saturating_add(extra)
        }
        StoredCommandReceipt::CreateVault(out) => estimated_write_outcome_bytes(out),
        StoredCommandReceipt::UpdateVault(out) | StoredCommandReceipt::DeleteVault(out) => {
            estimated_write_outcome_bytes(out)
        }
        StoredCommandReceipt::SyncApply(out) => {
            let extra = out.value().map_or(0, |v| {
                v.items.iter().fold(0usize, |acc, item| {
                    let reason_len = match &item.status {
                        cbx_domain::SyncEventApplyStatus::Failed { reason } => reason.len(),
                        _ => 0,
                    };
                    acc.saturating_add(std::mem::size_of_val(item))
                        .saturating_add(item.sync_uuid.len())
                        .saturating_add(reason_len)
                })
            });
            estimated_write_outcome_bytes(out).saturating_add(extra)
        }
    };
    entry_overhead.saturating_add(payload)
}

/// Bounded FIFO map storing recent compact command receipts so duplicate submissions of the same
/// [`CommandId`] within the active in-process window return the original terminal status without
/// re-executing mutations or retaining large undo payloads.
#[derive(Debug)]
pub(crate) struct CommandReceiptStore {
    max_entries: usize,
    max_bytes: usize,
    resident_bytes: usize,
    peak_resident_bytes: usize,
    order: VecDeque<CommandId>,
    entries: HashMap<CommandId, (StoredCommandReceipt, usize)>,
}

impl Default for CommandReceiptStore {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandReceiptStore {
    pub(crate) fn new() -> Self {
        Self::with_limits(MAX_COMMAND_RECEIPTS, MAX_COMMAND_RECEIPTS_BYTES)
    }

    pub(crate) fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            resident_bytes: 0,
            peak_resident_bytes: 0,
            order: VecDeque::new(),
            entries: HashMap::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(crate) const fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    pub(crate) const fn peak_resident_bytes(&self) -> usize {
        self.peak_resident_bytes
    }

    pub(crate) fn get(&self, id: CommandId) -> Option<&StoredCommandReceipt> {
        self.entries.get(&id).map(|(receipt, _)| receipt)
    }

    pub(crate) fn record(&mut self, id: CommandId, receipt: StoredCommandReceipt) {
        let bytes = estimated_receipt_bytes(&receipt);
        if let Some((slot, prev_bytes)) = self.entries.get_mut(&id) {
            self.resident_bytes = self
                .resident_bytes
                .saturating_sub(*prev_bytes)
                .saturating_add(bytes);
            *slot = receipt;
            *prev_bytes = bytes;
            self.evict_over_budget(Some(id));
            self.peak_resident_bytes = self.peak_resident_bytes.max(self.resident_bytes);
            return;
        }
        if bytes > self.max_bytes {
            // Do not retain a single oversized error message past the byte ceiling.
            return;
        }
        while self.entries.len() >= self.max_entries
            || self.resident_bytes.saturating_add(bytes) > self.max_bytes
        {
            if let Some(oldest) = self.order.pop_front() {
                if let Some((_, old_bytes)) = self.entries.remove(&oldest) {
                    self.resident_bytes = self.resident_bytes.saturating_sub(old_bytes);
                }
            } else {
                break;
            }
        }
        self.order.push_back(id);
        self.entries.insert(id, (receipt, bytes));
        self.resident_bytes = self.resident_bytes.saturating_add(bytes);
        self.peak_resident_bytes = self.peak_resident_bytes.max(self.resident_bytes);
    }

    fn evict_over_budget(&mut self, keep_id: Option<CommandId>) {
        while self.entries.len() > self.max_entries || self.resident_bytes > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if Some(oldest) == keep_id {
                self.order.push_back(oldest);
                if self.entries.len() <= 1 {
                    break;
                }
                continue;
            }
            if let Some((_, old_bytes)) = self.entries.remove(&oldest) {
                self.resident_bytes = self.resident_bytes.saturating_sub(old_bytes);
            }
        }
    }

    /// Drops cached receipts when switching to a different authoritative dataset.
    pub(crate) fn clear(&mut self) {
        self.order.clear();
        self.entries.clear();
        self.resident_bytes = 0;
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
            assert!(store.resident_bytes() <= MAX_COMMAND_RECEIPTS_BYTES);
        }
        assert_eq!(store.len(), MAX_COMMAND_RECEIPTS);
        assert!(store.peak_resident_bytes() <= MAX_COMMAND_RECEIPTS_BYTES);
        assert!(store.get(CommandId(1)).is_none());
        assert!(
            store
                .get(CommandId(MAX_COMMAND_RECEIPTS as u64 + 250))
                .is_some()
        );
    }

    #[test]
    fn counterexample_batch_delete_receipt_stores_only_compact_summary_under_tight_byte_cap() {
        let mut store = CommandReceiptStore::with_limits(16, 4096);
        for i in 1..=64_u64 {
            let cid = CommandId(i);
            store.record(
                cid,
                StoredCommandReceipt::BatchDelete(WriteOutcome::Committed {
                    command_id: cid,
                    data_revision: DataRevision(i),
                    projection_revision: ProjectionRevision(i),
                    cleanup_warning: None,
                    value: BatchDeleteSummary {
                        deleted_count: 10,
                        undo_captured_count: 10,
                        undo_payload_bytes: 16 * 1024 * 1024,
                    },
                }),
            );
            assert!(store.len() <= 16);
            assert!(store.resident_bytes() <= 4096);
        }
        assert!(store.peak_resident_bytes() <= 4096);
        store.clear();
        assert_eq!(store.len(), 0);
        assert_eq!(store.resident_bytes(), 0);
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
