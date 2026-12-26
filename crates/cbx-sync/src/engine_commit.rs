//! Stage-3 local SQLite commit coordinator for pulled peer synchronization batches.
//!
//! Enforces gap-safe peer watermark progression: a peer's remote sequence watermark advances
//! strictly in batch order and only when every event in the batch was confirmed (`Applied` or
//! `SkippedIdempotent`) via the caller-supplied authoritative applier.

use std::collections::BTreeSet;

use cbx_domain::{
    StorageError, SyncApplyReceipt, SyncEventApplyOutcome, SyncEventApplyStatus, SyncRunReport,
};
use cbx_storage::HistoryStore;

use crate::error::SyncError;

use super::{
    GROUP_CLOCK_REPLAY_PENDING_KEY, LOCAL_PUSHED_WATERMARK_KEY, LOCAL_REPO_SALT_WATERMARK_PREFIX,
    PulledPeerBatch, REMOTE_PEER_WATERMARK_PREFIX, SyncCommitPlan,
};

/// Per-batch commit summary returned by [`super::E2eeSyncCoordinator::commit_remote_stage_with_applier`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerBatchCommitSummary {
    pub peer_node_id: String,
    pub max_seq: i64,
    pub receipt: SyncApplyReceipt,
    pub watermark_advanced: bool,
    pub watermark_error: Option<String>,
}

/// Full outcome of Stage 3 local commit across all pulled peer batches.
#[derive(Debug, Clone)]
pub struct SyncPlanCommitOutcome {
    pub report: SyncRunReport,
    pub batch_summaries: Vec<PeerBatchCommitSummary>,
    pub failed_peers: BTreeSet<String>,
    pub first_error: Option<String>,
}

impl SyncPlanCommitOutcome {
    /// Returns `true` when every pulled batch and watermark update succeeded without gaps.
    pub fn is_complete(&self) -> bool {
        self.failed_peers.is_empty() && self.first_error.is_none()
    }
}

pub(super) fn commit_remote_stage_with_applier<F>(
    store: &HistoryStore,
    plan: SyncCommitPlan,
    mut apply_batch: F,
) -> Result<SyncPlanCommitOutcome, SyncError>
where
    F: FnMut(&PulledPeerBatch) -> Result<SyncApplyReceipt, SyncError>,
{
    let repo_epoch_key = format!("{LOCAL_REPO_SALT_WATERMARK_PREFIX}current");
    store
        .sync_oplog()
        .set_sync_watermark(&repo_epoch_key, plan.repo_epoch)?;

    if plan.repo_reset {
        let existing_peers = store
            .sync_oplog()
            .list_sync_watermarks_with_prefix(REMOTE_PEER_WATERMARK_PREFIX)?;
        for peer_id in existing_peers.keys() {
            let wm_key = format!("{REMOTE_PEER_WATERMARK_PREFIX}{peer_id}");
            store.sync_oplog().set_sync_watermark(&wm_key, 0)?;
        }
        store.sync_oplog().set_sync_watermark(
            LOCAL_PUSHED_WATERMARK_KEY,
            plan.pushed_watermark_seq.unwrap_or(0),
        )?;
    } else if let Some(pushed_seq) = plan.pushed_watermark_seq {
        let current_pushed = store
            .sync_oplog()
            .get_sync_watermark(LOCAL_PUSHED_WATERMARK_KEY)?;
        if pushed_seq > current_pushed {
            store
                .sync_oplog()
                .set_sync_watermark(LOCAL_PUSHED_WATERMARK_KEY, pushed_seq)?;
        }
    }

    let mut pulled_events = 0usize;
    let mut batch_summaries = Vec::with_capacity(plan.pulled_batches.len());
    let mut failed_peers: BTreeSet<String> = BTreeSet::new();
    let mut first_error: Option<String> = None;

    for batch in &plan.pulled_batches {
        if failed_peers.contains(&batch.peer_node_id) {
            let skipped_items = batch
                .events
                .iter()
                .enumerate()
                .map(|(index, ev)| SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: SyncEventApplyStatus::NotExecuted,
                })
                .collect();
            batch_summaries.push(PeerBatchCommitSummary {
                peer_node_id: batch.peer_node_id.clone(),
                max_seq: batch.max_seq,
                receipt: SyncApplyReceipt::from_items(skipped_items),
                watermark_advanced: false,
                watermark_error: None,
            });
            continue;
        }

        let receipt = match apply_batch(batch) {
            Ok(r) => r,
            Err(err) => {
                let msg = err.to_string();
                if first_error.is_none() {
                    first_error = Some(msg.clone());
                }
                failed_peers.insert(batch.peer_node_id.clone());
                let items = batch
                    .events
                    .iter()
                    .enumerate()
                    .map(|(index, ev)| SyncEventApplyOutcome {
                        index,
                        sync_uuid: ev.sync_uuid.clone(),
                        status: if index == 0 {
                            SyncEventApplyStatus::Failed {
                                reason: msg.clone(),
                            }
                        } else {
                            SyncEventApplyStatus::NotExecuted
                        },
                    })
                    .collect();
                batch_summaries.push(PeerBatchCommitSummary {
                    peer_node_id: batch.peer_node_id.clone(),
                    max_seq: batch.max_seq,
                    receipt: SyncApplyReceipt::from_items(items),
                    watermark_advanced: false,
                    watermark_error: None,
                });
                continue;
            }
        };

        pulled_events += receipt.applied_ops;

        if !receipt.all_confirmed() {
            failed_peers.insert(batch.peer_node_id.clone());
            if first_error.is_none() {
                let detail = receipt
                    .items
                    .iter()
                    .find_map(|item| match &item.status {
                        SyncEventApplyStatus::Failed { reason } => Some(reason.clone()),
                        _ => None,
                    })
                    .unwrap_or_else(|| "remote sync batch partially failed".to_owned());
                first_error = Some(format!(
                    "peer {} batch seq {} confirmed {}/{} events before failure: {}",
                    batch.peer_node_id,
                    batch.max_seq,
                    receipt.contiguous_confirmed_len,
                    receipt.total_accounted(),
                    detail
                ));
            }
            batch_summaries.push(PeerBatchCommitSummary {
                peer_node_id: batch.peer_node_id.clone(),
                max_seq: batch.max_seq,
                receipt,
                watermark_advanced: false,
                watermark_error: None,
            });
            continue;
        }

        let wm_key = format!("{REMOTE_PEER_WATERMARK_PREFIX}{}", batch.peer_node_id);
        let wm_res = (|| -> Result<bool, SyncError> {
            let current_peer_seq = store.sync_oplog().get_sync_watermark(&wm_key)?;
            if batch.max_seq > current_peer_seq || plan.repo_reset {
                store
                    .sync_oplog()
                    .set_sync_watermark(&wm_key, batch.max_seq)?;
                Ok(true)
            } else {
                Ok(false)
            }
        })();

        match wm_res {
            Ok(advanced) => {
                batch_summaries.push(PeerBatchCommitSummary {
                    peer_node_id: batch.peer_node_id.clone(),
                    max_seq: batch.max_seq,
                    receipt,
                    watermark_advanced: advanced,
                    watermark_error: None,
                });
            }
            Err(err) => {
                let msg = err.to_string();
                if first_error.is_none() {
                    first_error = Some(format!(
                        "peer {} batch seq {} applied cleanly but watermark confirmation failed: {}",
                        batch.peer_node_id, batch.max_seq, msg
                    ));
                }
                failed_peers.insert(batch.peer_node_id.clone());
                batch_summaries.push(PeerBatchCommitSummary {
                    peer_node_id: batch.peer_node_id.clone(),
                    max_seq: batch.max_seq,
                    receipt,
                    watermark_advanced: false,
                    watermark_error: Some(msg),
                });
            }
        }
    }

    if plan.replayed_group_clocks && failed_peers.is_empty() {
        store
            .sync_oplog()
            .set_sync_watermark(GROUP_CLOCK_REPLAY_PENDING_KEY, 0)?;
    }

    Ok(SyncPlanCommitOutcome {
        report: SyncRunReport {
            pushed_events: plan.pushed_events,
            pulled_events,
            pushed_blobs: plan.pushed_blobs,
            pulled_blobs: plan.pulled_blobs,
        },
        batch_summaries,
        failed_peers,
        first_error,
    })
}

pub(super) fn commit_remote_stage_direct_outcome(
    store: &HistoryStore,
    plan: SyncCommitPlan,
    now_ms: i64,
) -> Result<SyncPlanCommitOutcome, SyncError> {
    commit_remote_stage_with_applier(store, plan, |batch| {
        let mut items = Vec::with_capacity(batch.events.len());
        let mut halted = false;
        for (index, ev) in batch.events.iter().enumerate() {
            if halted {
                items.push(SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: SyncEventApplyStatus::NotExecuted,
                });
                continue;
            }
            match store.sync_oplog().apply_remote_sync_event(ev, now_ms) {
                Ok(true) => items.push(SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: SyncEventApplyStatus::Applied,
                }),
                Ok(false) => items.push(SyncEventApplyOutcome {
                    index,
                    sync_uuid: ev.sync_uuid.clone(),
                    status: SyncEventApplyStatus::SkippedIdempotent,
                }),
                Err(err) => {
                    halted = true;
                    items.push(SyncEventApplyOutcome {
                        index,
                        sync_uuid: ev.sync_uuid.clone(),
                        status: SyncEventApplyStatus::Failed {
                            reason: err.to_string(),
                        },
                    });
                }
            }
        }
        Ok(SyncApplyReceipt::from_items(items))
    })
}

pub(super) fn commit_remote_stage_direct(
    store: &HistoryStore,
    plan: SyncCommitPlan,
    now_ms: i64,
) -> Result<SyncRunReport, SyncError> {
    let outcome = commit_remote_stage_direct_outcome(store, plan, now_ms)?;
    if let Some(err) = outcome.first_error {
        return Err(SyncError::Storage(StorageError::database(err)));
    }
    Ok(outcome.report)
}
