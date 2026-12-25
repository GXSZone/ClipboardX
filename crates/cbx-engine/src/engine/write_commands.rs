//! Checked five-state [`WriteOutcome`] executors for create, edit, pin, batch delete,
//! undo restore, vault writes, and remote sync batch application on [`CoreEngine`].

use cbx_domain::{
    BatchDeleteCommand, BatchDeleteOutcome, BatchDeleteSummary, BatchRestoreOutcome, ClipItemId,
    ClipboardXError, CommandId, CreateTextCommand, CreateVaultEntryCommand, DataRevision,
    DatasetEpoch, DeleteVaultEntryCommand, PinItemCommand, RestoreDeletedBatchCommand,
    RestoreItemOutcome, RestoreItemStatus, StorageError, SyncApplyReceipt, UpdateItemTextCommand,
    UpdateVaultEntryCommand, VaultEntryId, VaultEpoch, WriteOutcome, WriteRejectReason,
};
use cbx_storage::SyncBatchEvent;

use crate::clip_ops::{self, current_unix_ms};
use crate::command_receipts::StoredCommandReceipt;

use super::{CoreEngine, MutationEffects};

impl CoreEngine {
    /// Returns `(entry_count, resident_bytes, peak_resident_bytes)` of the bounded in-process
    /// command deduplication receipt cache.
    pub fn command_receipt_stats(&self) -> (usize, usize, usize) {
        (
            self.command_receipts.len(),
            self.command_receipts.resident_bytes(),
            self.command_receipts.peak_resident_bytes(),
        )
    }

    fn check_dataset_epoch(
        &self,
        _command_id: CommandId,
        expected: Option<DatasetEpoch>,
    ) -> Option<WriteRejectReason> {
        let live = self.revocation_gate.current_epochs().dataset;
        if let Some(exp) = expected
            && exp != live
        {
            return Some(WriteRejectReason::DatasetEpochMismatch {
                expected: exp,
                actual: live,
            });
        }
        None
    }

    fn check_vault_epochs(
        &self,
        expected_dataset: Option<DatasetEpoch>,
        expected_vault: Option<VaultEpoch>,
    ) -> Option<WriteRejectReason> {
        let live = self.revocation_gate.current_epochs();
        if let Some(exp_ds) = expected_dataset
            && exp_ds != live.dataset
        {
            return Some(WriteRejectReason::DatasetEpochMismatch {
                expected: exp_ds,
                actual: live.dataset,
            });
        }
        if let Some(exp_vault) = expected_vault
            && exp_vault != live.vault
        {
            return Some(WriteRejectReason::Unauthorized);
        }
        if !self.vault.is_unlocked() {
            return Some(WriteRejectReason::Unauthorized);
        }
        None
    }

    fn finish_committed_outcome<T>(
        &mut self,
        command_id: CommandId,
        effects: MutationEffects,
        value: T,
    ) -> WriteOutcome<T> {
        self.finish_committed_outcome_with_cleanup(command_id, effects, value, None)
    }

    fn finish_committed_outcome_with_cleanup<T>(
        &mut self,
        command_id: CommandId,
        effects: MutationEffects,
        value: T,
        cleanup_warning: Option<String>,
    ) -> WriteOutcome<T> {
        let data_revision = DataRevision(self.data_revision);
        let outcome = match self.apply_effects_classified(effects) {
            Ok(projection_revision) => WriteOutcome::Committed {
                command_id,
                data_revision,
                projection_revision,
                cleanup_warning,
                value,
            },
            Err((pending, err)) => WriteOutcome::CommittedProjectionPending {
                command_id,
                data_revision,
                pending,
                error: err.to_string(),
                cleanup_warning,
                value,
            },
        };
        #[cfg(feature = "fault-injection")]
        {
            let detail = format!("cmd={};rev={}", command_id.0, data_revision.0);
            cbx_config::fault_point::notify_and_park_if_armed(
                "after_commit_before_receipt",
                &detail,
            );
        }
        outcome
    }

    /// Retries deferred post-commit CAS blob cleanups without modifying business records or
    /// replaying any delete command.
    pub fn retry_pending_blob_cleanups(&self) -> cbx_storage::PendingBlobCleanupRetryReport {
        self.store.retry_pending_blob_cleanups()
    }

    /// Returns the number of deferred post-commit CAS blob cleanup candidates currently queued.
    pub fn pending_blob_cleanup_count(&self) -> usize {
        self.store.pending_blob_cleanup_count()
    }

    /// Creates a manual text clip under the five-state [`WriteOutcome`] contract with bounded
    /// in-process `command_id` deduplication so dropped receipts never duplicate inserts.
    pub fn execute_create_text(&mut self, cmd: CreateTextCommand) -> WriteOutcome<ClipItemId> {
        if let Some(StoredCommandReceipt::CreateText(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) = self.check_dataset_epoch(cmd.command_id, cmd.expected_dataset_epoch) {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::CreateText(outcome.clone()),
            );
            return outcome;
        }
        if cmd.text.is_empty() {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::InvalidArgument("text must not be empty".to_owned()),
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::CreateText(outcome.clone()),
            );
            return outcome;
        }

        let created_id =
            match clip_ops::create_text_item(&self.store, &cmd.text, &cmd.alias, cmd.group_id) {
                Ok(id) => id,
                Err(err) => {
                    let outcome = WriteOutcome::NotCommitted {
                        command_id: cmd.command_id,
                        reason: err.to_string(),
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::CreateText(outcome.clone()),
                    );
                    return outcome;
                }
            };

        self.revocation_gate.unsuppress_clips(&[created_id]);
        self.advance_data_revision();
        let outcome = if let Err(err) = self.upsert_hot_item_from_storage(created_id) {
            self.snapshot_dirty = true;
            self.projection_tracker.mark_pending(
                cbx_domain::ProjectionPendingKind::HotIndexReload,
                err.to_string(),
            );
            WriteOutcome::CommittedProjectionPending {
                command_id: cmd.command_id,
                data_revision: DataRevision(self.data_revision),
                pending: cbx_domain::ProjectionPendingKind::HotIndexReload,
                error: err.to_string(),
                cleanup_warning: None,
                value: created_id,
            }
        } else {
            self.finish_committed_outcome(
                cmd.command_id,
                MutationEffects::TOTAL_COUNT
                    | MutationEffects::TAGS_AND_EVICTION
                    | MutationEffects::SNAPSHOT,
                created_id,
            )
        };
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::CreateText(outcome.clone()),
        );
        outcome
    }

    /// Updates a clip's text with optional optimistic `updated_at_ms` conflict detection.
    pub fn execute_update_item_text(
        &mut self,
        cmd: UpdateItemTextCommand,
    ) -> WriteOutcome<ClipItemId> {
        if let Some(StoredCommandReceipt::UpdateItemText(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) = self.check_dataset_epoch(cmd.command_id, cmd.expected_dataset_epoch) {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::UpdateItemText(outcome.clone()),
            );
            return outcome;
        }
        if cmd.new_text.is_empty() {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::InvalidArgument("new_text must not be empty".to_owned()),
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::UpdateItemText(outcome.clone()),
            );
            return outcome;
        }

        let current = match self.store.clips().get_item(cmd.id) {
            Ok(item) => item,
            Err(StorageError::NotFound(_)) => {
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::NotFound,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::UpdateItemText(outcome.clone()),
                );
                return outcome;
            }
            Err(err) => {
                let outcome = WriteOutcome::NotCommitted {
                    command_id: cmd.command_id,
                    reason: err.to_string(),
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::UpdateItemText(outcome.clone()),
                );
                return outcome;
            }
        };

        if let Some(expected_ts) = cmd.expected_updated_at_ms
            && current.summary.updated_at_ms != expected_ts
        {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::VersionConflict {
                    expected_updated_at_ms: expected_ts,
                    actual_updated_at_ms: current.summary.updated_at_ms,
                },
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::UpdateItemText(outcome.clone()),
            );
            return outcome;
        }

        let new_id = match clip_ops::update_item_text(&self.store, cmd.id, &cmd.new_text) {
            Ok(id) => id,
            Err(err) => {
                let outcome = WriteOutcome::NotCommitted {
                    command_id: cmd.command_id,
                    reason: err.to_string(),
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::UpdateItemText(outcome.clone()),
                );
                return outcome;
            }
        };

        if new_id != cmd.id {
            self.hot_index.remove(cmd.id);
        }
        self.revocation_gate.unsuppress_clips(&[new_id]);
        self.advance_data_revision();
        let outcome = if let Err(err) = self.upsert_hot_item_from_storage(new_id) {
            self.snapshot_dirty = true;
            self.projection_tracker.mark_pending(
                cbx_domain::ProjectionPendingKind::HotIndexReload,
                err.to_string(),
            );
            WriteOutcome::CommittedProjectionPending {
                command_id: cmd.command_id,
                data_revision: DataRevision(self.data_revision),
                pending: cbx_domain::ProjectionPendingKind::HotIndexReload,
                error: err.to_string(),
                cleanup_warning: None,
                value: new_id,
            }
        } else {
            self.finish_committed_outcome(
                cmd.command_id,
                MutationEffects::TOTAL_COUNT
                    | MutationEffects::TAGS_AND_EVICTION
                    | MutationEffects::PIN_ORDERS
                    | MutationEffects::SNAPSHOT,
                new_id,
            )
        };
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::UpdateItemText(outcome.clone()),
        );
        outcome
    }

    /// Pins or unpins a single clip item under the five-state [`WriteOutcome`] contract.
    pub fn execute_pin_item(&mut self, cmd: PinItemCommand) -> WriteOutcome<Option<i64>> {
        if let Some(StoredCommandReceipt::PinItem(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) = self.check_dataset_epoch(cmd.command_id, cmd.expected_dataset_epoch) {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::PinItem(outcome.clone()),
            );
            return outcome;
        }

        let pin_res: Result<Option<i64>, StorageError> = if cmd.pin {
            self.store.clips().pin_item(cmd.id).map(Some)
        } else {
            self.store
                .clips()
                .unpin_item(cmd.id)
                .map(|changed| changed.then_some(0))
        };

        let pin_rank = match pin_res {
            Ok(rank) => rank,
            Err(StorageError::NotFound(_)) => {
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::NotFound,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::PinItem(outcome.clone()),
                );
                return outcome;
            }
            Err(err) => {
                let outcome = WriteOutcome::NotCommitted {
                    command_id: cmd.command_id,
                    reason: err.to_string(),
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::PinItem(outcome.clone()),
                );
                return outcome;
            }
        };

        self.advance_data_revision();
        let outcome = self.finish_committed_outcome(
            cmd.command_id,
            MutationEffects::PIN_ORDERS | MutationEffects::SNAPSHOT,
            pin_rank,
        );
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::PinItem(outcome.clone()),
        );
        outcome
    }

    /// Executes an atomic single-transaction batch deletion under [`WriteOutcome`], keeping undo
    /// snapshots and revocation suppression intact even if post-commit projection refresh fails.
    ///
    /// Deduplication receipts record only [`BatchDeleteSummary`] metadata; duplicate submissions of
    /// the same [`CommandId`] within the in-process receipt window return the original terminal
    /// status with an empty undo snapshot vector so receipts never retain or resurrect expired undo
    /// payloads.
    pub fn execute_delete_items_batch(
        &mut self,
        cmd: BatchDeleteCommand,
    ) -> WriteOutcome<BatchDeleteOutcome> {
        if let Some(StoredCommandReceipt::BatchDelete(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached
                .clone()
                .map_value(|summary| (summary.deleted_count, Vec::new()));
        }
        if let Some(reason) = self.check_dataset_epoch(cmd.command_id, cmd.expected_dataset_epoch) {
            let receipt = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::BatchDelete(receipt.clone()),
            );
            return receipt.map_value(|summary| (summary.deleted_count, Vec::new()));
        }
        if cmd.ids.is_empty() {
            let receipt = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::InvalidArgument(
                    "batch delete requires at least one clip id".to_owned(),
                ),
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::BatchDelete(receipt.clone()),
            );
            return receipt.map_value(|summary| (summary.deleted_count, Vec::new()));
        }

        let snapshots = cmd
            .undo_budget
            .map(|b| clip_ops::capture_items_for_undo_bounded(&self.store, &cmd.ids, b))
            .unwrap_or_default();
        let was_complete = self.hot_index.is_complete_mirror();
        let any_top_pinned = cmd.ids.iter().any(|&id| {
            self.hot_index
                .get_summary(id)
                .is_some_and(|s| s.is_top_pinned())
        }) || snapshots.iter().any(|s| s.item.summary.is_top_pinned());

        self.revocation_gate.suppress_clips(&cmd.ids);
        let (deleted, cleanup_warning) =
            match self.store.clips().delete_items_batch_checked(&cmd.ids) {
                Ok(res) => (res.deleted, res.cleanup_warning),
                Err(StorageError::CommitUncertain(detail)) => {
                    // Commit durability is uncertain: keep revocation suppression active until
                    // authoritative reconciliation resolves what actually committed.
                    let receipt = WriteOutcome::UnknownOutcome {
                        command_id: cmd.command_id,
                        reason: detail.to_string(),
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::BatchDelete(receipt.clone()),
                    );
                    return receipt.map_value(|summary| (summary.deleted_count, Vec::new()));
                }
                Err(err) => {
                    self.revocation_gate.unsuppress_clips(&cmd.ids);
                    let receipt = WriteOutcome::NotCommitted {
                        command_id: cmd.command_id,
                        reason: err.to_string(),
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::BatchDelete(receipt.clone()),
                    );
                    return receipt.map_value(|summary| (summary.deleted_count, Vec::new()));
                }
            };

        if deleted == 0 {
            self.revocation_gate.unsuppress_clips(&cmd.ids);
            let receipt = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::NotFound,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::BatchDelete(receipt.clone()),
            );
            return receipt.map_value(|summary| (summary.deleted_count, Vec::new()));
        }

        let undo_captured_count = snapshots.len();
        let undo_payload_bytes: usize = snapshots
            .iter()
            .fold(0usize, |acc, s| acc.saturating_add(s.estimated_bytes()));
        let summary = BatchDeleteSummary {
            deleted_count: deleted,
            undo_captured_count,
            undo_payload_bytes,
        };

        self.advance_data_revision();
        self.hot_index.remove_many(&cmd.ids);
        for &id in &cmd.ids {
            self.borrow_tracker.forget_item(id);
        }
        let mut effects = MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT;
        if !was_complete && self.hot_index.len() < self.hot_index.soft_cap() {
            effects = effects | MutationEffects::HOT_RELOAD;
        } else {
            effects = effects | MutationEffects::TOTAL_COUNT;
            if any_top_pinned {
                effects = effects | MutationEffects::PIN_ORDERS;
            }
        }
        let summary_outcome = self.finish_committed_outcome_with_cleanup(
            cmd.command_id,
            effects,
            summary,
            cleanup_warning,
        );
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::BatchDelete(summary_outcome.clone()),
        );
        let mut snapshots_once = Some(snapshots);
        summary_outcome.map_value(|s| (s.deleted_count, snapshots_once.take().unwrap_or_default()))
    }

    /// Restores deleted snapshots under a partitioned per-item [`BatchRestoreOutcome`] contract:
    ///
    /// - Every snapshot is verified against authoritative active storage before writing; database
    ///   read errors are recorded as [`RestoreItemStatus::Failed`] and never treated as absent.
    /// - Items with a newer active version are recorded as [`RestoreItemStatus::SkippedNewerVersion`]
    ///   and never overwritten; items already restored by another operation or prior retry are
    ///   recorded as [`RestoreItemStatus::AlreadyRestored`] without duplicate writes.
    /// - If verification or persistence fails mid-batch, execution halts immediately and marks all
    ///   remaining items [`RestoreItemStatus::NotExecuted`] so the three sets (succeeded, failed,
    ///   not-executed) are mutually exclusive and cover every submitted item.
    pub fn execute_restore_deleted_batch(
        &mut self,
        cmd: RestoreDeletedBatchCommand,
    ) -> WriteOutcome<BatchRestoreOutcome> {
        if let Some(StoredCommandReceipt::RestoreBatch(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) = self.check_dataset_epoch(cmd.command_id, cmd.expected_dataset_epoch) {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::RestoreBatch(outcome.clone()),
            );
            return outcome;
        }
        if cmd.snapshots.is_empty() {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::InvalidArgument(
                    "restore batch requires at least one undo snapshot".to_owned(),
                ),
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::RestoreBatch(outcome.clone()),
            );
            return outcome;
        }

        let total_items = cmd.snapshots.len();
        let mut item_outcomes: Vec<RestoreItemOutcome> = Vec::with_capacity(total_items);
        let mut restored_ids: Vec<ClipItemId> = Vec::new();
        let mut any_pinned = false;
        let mut halted_reason: Option<String> = None;

        for (idx, snap) in cmd.snapshots.iter().enumerate() {
            let original_id = snap.item.summary.id;
            let content_hash = snap.item.summary.content_hash.clone();
            if halted_reason.is_some() {
                item_outcomes.push(RestoreItemOutcome {
                    original_id,
                    content_hash,
                    status: RestoreItemStatus::NotExecuted,
                });
                continue;
            }

            // Authoritative pre-check: read errors MUST NOT be treated as missing rows.
            match self
                .store
                .clips()
                .lookup_active_item_for_restore(original_id, &content_hash)
            {
                Err(read_err) => {
                    let msg = read_err.to_string();
                    halted_reason = Some(msg.clone());
                    item_outcomes.push(RestoreItemOutcome {
                        original_id,
                        content_hash,
                        status: RestoreItemStatus::Failed { reason: msg },
                    });
                    continue;
                }
                Ok(Some((existing_id, actual_updated_at_ms))) => {
                    if actual_updated_at_ms > snap.item.summary.updated_at_ms {
                        item_outcomes.push(RestoreItemOutcome {
                            original_id,
                            content_hash,
                            status: RestoreItemStatus::SkippedNewerVersion {
                                existing_id,
                                expected_updated_at_ms: snap.item.summary.updated_at_ms,
                                actual_updated_at_ms,
                            },
                        });
                    } else {
                        item_outcomes.push(RestoreItemOutcome {
                            original_id,
                            content_hash,
                            status: RestoreItemStatus::AlreadyRestored { existing_id },
                        });
                    }
                    continue;
                }
                Ok(None) => {}
            }

            match clip_ops::restore_deleted_item(&self.store, snap) {
                Ok(Some(id)) => {
                    restored_ids.push(id);
                    any_pinned |= snap.item.summary.pin_order.is_some();
                    item_outcomes.push(RestoreItemOutcome {
                        original_id,
                        content_hash,
                        status: RestoreItemStatus::Restored { restored_id: id },
                    });
                }
                Ok(None) => {
                    let reason = format!(
                        "restore returned no active item id for item {}/{}",
                        idx + 1,
                        total_items
                    );
                    halted_reason = Some(reason.clone());
                    item_outcomes.push(RestoreItemOutcome {
                        original_id,
                        content_hash,
                        status: RestoreItemStatus::Failed { reason },
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    halted_reason = Some(msg.clone());
                    item_outcomes.push(RestoreItemOutcome {
                        original_id,
                        content_hash,
                        status: RestoreItemStatus::Failed { reason: msg },
                    });
                }
            }
        }

        let report = BatchRestoreOutcome::from_items(item_outcomes);
        debug_assert_eq!(report.total_accounted(), total_items);

        // Single-item pure version conflict preserves direct `Rejected::VersionConflict`.
        if total_items == 1
            && let Some(RestoreItemOutcome {
                status:
                    RestoreItemStatus::SkippedNewerVersion {
                        expected_updated_at_ms,
                        actual_updated_at_ms,
                        ..
                    },
                ..
            }) = report.items.first()
        {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason: WriteRejectReason::VersionConflict {
                    expected_updated_at_ms: *expected_updated_at_ms,
                    actual_updated_at_ms: *actual_updated_at_ms,
                },
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::RestoreBatch(outcome.clone()),
            );
            return outcome;
        }

        // First-item failure with zero restored/reconciled prefix means zero writes committed.
        if report.restored_count == 0
            && report.already_restored_count == 0
            && report.skipped_conflict_count == 0
            && let Some(reason) = halted_reason
        {
            let outcome = WriteOutcome::NotCommitted {
                command_id: cmd.command_id,
                reason: format!(
                    "item 1/{total_items} failed (0 restored, {} failed, {} not_executed): {reason}",
                    report.failed_count, report.not_executed_count
                ),
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::RestoreBatch(outcome.clone()),
            );
            return outcome;
        }

        if !restored_ids.is_empty() {
            self.revocation_gate.unsuppress_clips(&restored_ids);
            self.advance_data_revision();
            for &id in &restored_ids {
                if let Err(err) = self.upsert_hot_item_from_storage(id) {
                    self.snapshot_dirty = true;
                    self.projection_tracker.mark_pending(
                        cbx_domain::ProjectionPendingKind::HotIndexReload,
                        err.to_string(),
                    );
                    let outcome = WriteOutcome::CommittedProjectionPending {
                        command_id: cmd.command_id,
                        data_revision: DataRevision(self.data_revision),
                        pending: cbx_domain::ProjectionPendingKind::HotIndexReload,
                        error: err.to_string(),
                        cleanup_warning: None,
                        value: report,
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::RestoreBatch(outcome.clone()),
                    );
                    return outcome;
                }
            }
            let mut effects = MutationEffects::TOTAL_COUNT
                | MutationEffects::TAGS_AND_EVICTION
                | MutationEffects::SNAPSHOT;
            if any_pinned {
                effects = effects | MutationEffects::PIN_ORDERS;
            }
            let outcome = self.finish_committed_outcome(cmd.command_id, effects, report);
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::RestoreBatch(outcome.clone()),
            );
            return outcome;
        }

        // All items were already restored or skipped as newer versions without new DB writes:
        // return an honest Committed outcome carrying the exact per-item partition.
        let outcome = WriteOutcome::Committed {
            command_id: cmd.command_id,
            data_revision: DataRevision(self.data_revision),
            projection_revision: self.snapshot_handle().load().projection_revision,
            cleanup_warning: None,
            value: report,
        };
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::RestoreBatch(outcome.clone()),
        );
        outcome
    }

    /// Creates an encrypted vault entry under [`WriteOutcome`], enforcing vault session epochs.
    pub fn execute_create_vault_entry(
        &mut self,
        cmd: CreateVaultEntryCommand,
    ) -> WriteOutcome<VaultEntryId> {
        if let Some(StoredCommandReceipt::CreateVault(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) =
            self.check_vault_epochs(cmd.expected_dataset_epoch, cmd.expected_vault_epoch)
        {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::CreateVault(outcome.clone()),
            );
            return outcome;
        }
        let res = self.vault.create_entry(&cmd.draft);
        self.sync_snapshot_if_vault_locked(&res);
        let id = match res {
            Ok(id) => id,
            Err(ClipboardXError::Storage(StorageError::VaultLocked)) => {
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::Unauthorized,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::CreateVault(outcome.clone()),
                );
                return outcome;
            }
            Err(err) => {
                let outcome = WriteOutcome::NotCommitted {
                    command_id: cmd.command_id,
                    reason: err.to_string(),
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::CreateVault(outcome.clone()),
                );
                return outcome;
            }
        };
        self.advance_data_revision();
        let outcome =
            self.finish_committed_outcome(cmd.command_id, MutationEffects::VAULT_AND_SNAPSHOT, id);
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::CreateVault(outcome.clone()),
        );
        outcome
    }

    /// Updates an encrypted vault entry under [`WriteOutcome`], enforcing vault session epochs.
    pub fn execute_update_vault_entry(&mut self, cmd: UpdateVaultEntryCommand) -> WriteOutcome<()> {
        if let Some(StoredCommandReceipt::UpdateVault(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) =
            self.check_vault_epochs(cmd.expected_dataset_epoch, cmd.expected_vault_epoch)
        {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::UpdateVault(outcome.clone()),
            );
            return outcome;
        }
        if let Some(expected_updated_at_ms) = cmd.expected_updated_at_ms {
            let live_updated_at_ms = match self.vault.list_row_metas("") {
                Ok(rows) => rows
                    .into_iter()
                    .find(|r| r.id == cmd.id)
                    .map(|r| r.updated_at_ms),
                Err(ClipboardXError::Storage(StorageError::VaultLocked)) => {
                    let outcome = WriteOutcome::Rejected {
                        command_id: cmd.command_id,
                        reason: WriteRejectReason::Unauthorized,
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::UpdateVault(outcome.clone()),
                    );
                    return outcome;
                }
                Err(err) => {
                    let outcome = WriteOutcome::NotCommitted {
                        command_id: cmd.command_id,
                        reason: err.to_string(),
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::UpdateVault(outcome.clone()),
                    );
                    return outcome;
                }
            };
            match live_updated_at_ms {
                None => {
                    let outcome = WriteOutcome::Rejected {
                        command_id: cmd.command_id,
                        reason: WriteRejectReason::NotFound,
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::UpdateVault(outcome.clone()),
                    );
                    return outcome;
                }
                Some(actual_updated_at_ms) if actual_updated_at_ms != expected_updated_at_ms => {
                    let outcome = WriteOutcome::Rejected {
                        command_id: cmd.command_id,
                        reason: WriteRejectReason::VersionConflict {
                            expected_updated_at_ms,
                            actual_updated_at_ms,
                        },
                    };
                    self.command_receipts.record(
                        cmd.command_id,
                        StoredCommandReceipt::UpdateVault(outcome.clone()),
                    );
                    return outcome;
                }
                Some(_) => {}
            }
        }
        let res = self.vault.update_entry(cmd.id, &cmd.draft);
        self.sync_snapshot_if_vault_locked(&res);
        match res {
            Ok(()) => {}
            Err(ClipboardXError::Storage(StorageError::VaultLocked)) => {
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::Unauthorized,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::UpdateVault(outcome.clone()),
                );
                return outcome;
            }
            Err(ClipboardXError::Storage(StorageError::NotFound(_))) => {
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::NotFound,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::UpdateVault(outcome.clone()),
                );
                return outcome;
            }
            Err(err) => {
                let outcome = WriteOutcome::NotCommitted {
                    command_id: cmd.command_id,
                    reason: err.to_string(),
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::UpdateVault(outcome.clone()),
                );
                return outcome;
            }
        }
        self.advance_data_revision();
        let outcome =
            self.finish_committed_outcome(cmd.command_id, MutationEffects::VAULT_AND_SNAPSHOT, ());
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::UpdateVault(outcome.clone()),
        );
        outcome
    }

    /// Deletes an encrypted vault entry under [`WriteOutcome`], keeping suppression active on commit.
    pub fn execute_delete_vault_entry(&mut self, cmd: DeleteVaultEntryCommand) -> WriteOutcome<()> {
        if let Some(StoredCommandReceipt::DeleteVault(cached)) =
            self.command_receipts.get(cmd.command_id)
        {
            return cached.clone();
        }
        if let Some(reason) =
            self.check_vault_epochs(cmd.expected_dataset_epoch, cmd.expected_vault_epoch)
        {
            let outcome = WriteOutcome::Rejected {
                command_id: cmd.command_id,
                reason,
            };
            self.command_receipts.record(
                cmd.command_id,
                StoredCommandReceipt::DeleteVault(outcome.clone()),
            );
            return outcome;
        }
        self.revocation_gate.suppress_vault_entry(cmd.id);
        let res = self.vault.delete_entry(cmd.id);
        self.sync_snapshot_if_vault_locked(&res);
        match res {
            Ok(()) => {}
            Err(ClipboardXError::Storage(StorageError::VaultLocked)) => {
                self.revocation_gate.unsuppress_vault_entry(cmd.id);
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::Unauthorized,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::DeleteVault(outcome.clone()),
                );
                return outcome;
            }
            Err(ClipboardXError::Storage(StorageError::NotFound(_))) => {
                self.revocation_gate.unsuppress_vault_entry(cmd.id);
                let outcome = WriteOutcome::Rejected {
                    command_id: cmd.command_id,
                    reason: WriteRejectReason::NotFound,
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::DeleteVault(outcome.clone()),
                );
                return outcome;
            }
            Err(err) => {
                self.revocation_gate.unsuppress_vault_entry(cmd.id);
                let outcome = WriteOutcome::NotCommitted {
                    command_id: cmd.command_id,
                    reason: err.to_string(),
                };
                self.command_receipts.record(
                    cmd.command_id,
                    StoredCommandReceipt::DeleteVault(outcome.clone()),
                );
                return outcome;
            }
        }
        self.advance_data_revision();
        let outcome =
            self.finish_committed_outcome(cmd.command_id, MutationEffects::VAULT_AND_SNAPSHOT, ());
        self.command_receipts.record(
            cmd.command_id,
            StoredCommandReceipt::DeleteVault(outcome.clone()),
        );
        outcome
    }

    /// Applies a batch of remote synchronization events under [`WriteOutcome`], enforcing dataset
    /// epoch validation, bounded deduplication, per-event partitioned outcomes, and strict
    /// separation between business partial failures and post-commit projection rebuild lag.
    pub fn execute_sync_apply_batch(
        &mut self,
        command_id: CommandId,
        expected_dataset_epoch: Option<DatasetEpoch>,
        events: &[SyncBatchEvent],
    ) -> WriteOutcome<SyncApplyReceipt> {
        self.sync_apply_batch_hits = self.sync_apply_batch_hits.saturating_add(1);
        if let Some(StoredCommandReceipt::SyncApply(cached)) = self.command_receipts.get(command_id)
        {
            return cached.clone();
        }
        if let Some(reason) = self.check_dataset_epoch(command_id, expected_dataset_epoch) {
            let outcome = WriteOutcome::Rejected { command_id, reason };
            self.command_receipts
                .record(command_id, StoredCommandReceipt::SyncApply(outcome.clone()));
            return outcome;
        }
        if events.is_empty() {
            let outcome = WriteOutcome::Rejected {
                command_id,
                reason: WriteRejectReason::InvalidArgument(
                    "sync apply batch must not be empty".to_owned(),
                ),
            };
            self.command_receipts
                .record(command_id, StoredCommandReceipt::SyncApply(outcome.clone()));
            return outcome;
        }

        let now_ms = current_unix_ms();
        let mut items: Vec<cbx_domain::SyncEventApplyOutcome> = Vec::with_capacity(events.len());
        let mut halted_error: Option<String> = None;

        for (index, ev) in events.iter().enumerate() {
            if halted_error.is_some() {
                items.push(cbx_domain::SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: cbx_domain::SyncEventApplyStatus::NotExecuted,
                });
                continue;
            }
            match self.store.sync_oplog().apply_remote_sync_event(ev, now_ms) {
                Ok(true) => items.push(cbx_domain::SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: cbx_domain::SyncEventApplyStatus::Applied,
                }),
                Ok(false) => items.push(cbx_domain::SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: cbx_domain::SyncEventApplyStatus::SkippedIdempotent,
                }),
                Err(err) => {
                    let msg = err.to_string();
                    halted_error = Some(msg.clone());
                    items.push(cbx_domain::SyncEventApplyOutcome {
                        index,
                        sync_uuid: ev.sync_uuid.clone(),
                        status: cbx_domain::SyncEventApplyStatus::Failed { reason: msg },
                    });
                }
            }
        }

        let receipt = SyncApplyReceipt::from_items(items);
        debug_assert_eq!(receipt.total_accounted(), events.len());

        // First-event failure with zero confirmed prefix committed nothing.
        if receipt.contiguous_confirmed_len == 0
            && let Some(reason) = halted_error
        {
            let outcome = WriteOutcome::NotCommitted {
                command_id,
                reason: format!(
                    "event 1/{} failed (0 applied, 0 skipped, {} failed, {} not_executed): {reason}",
                    events.len(),
                    receipt.failed_ops,
                    receipt.not_executed_ops
                ),
            };
            self.command_receipts
                .record(command_id, StoredCommandReceipt::SyncApply(outcome.clone()));
            return outcome;
        }

        if receipt.applied_ops > 0 {
            self.advance_data_revision();
            // Refresh projections so the committed prefix is visible immediately; any business
            // failure stays recorded inside `receipt` rather than masquerading as projection lag.
            let outcome =
                self.finish_committed_outcome(command_id, MutationEffects::ALL_STORAGE, receipt);
            self.command_receipts
                .record(command_id, StoredCommandReceipt::SyncApply(outcome.clone()));
            return outcome;
        }

        // Prefix consisted solely of idempotent skips (with or without a trailing business error).
        let outcome = WriteOutcome::Committed {
            command_id,
            data_revision: DataRevision(self.data_revision),
            projection_revision: cbx_domain::ProjectionRevision(self.revision),
            cleanup_warning: None,
            value: receipt,
        };
        self.command_receipts
            .record(command_id, StoredCommandReceipt::SyncApply(outcome.clone()));
        outcome
    }
}
