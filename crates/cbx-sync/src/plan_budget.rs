//! Overflow-checked memory byte-budget estimation and Stage-2 pull staging tracker for
//! synchronization commit plans.

use cbx_storage::SyncBatchEvent;

use crate::cache::CachedNodeFingerprint;
use crate::engine::{PulledPeerBatch, SyncCommitPlan};
use crate::error::SyncError;

/// Default Stage-2 in-memory staging byte cap (`64 MiB`), aligned with `CoreEngineActor`'s
/// bounded work queue byte budget.
pub const DEFAULT_SYNC_STAGE_MAX_BYTES: usize = 64 * 1024 * 1024;

#[inline]
fn add_checked(total: usize, add: usize) -> Option<usize> {
    total.checked_add(add)
}

/// Computes the conservative held-memory byte cost of a single [`SyncBatchEvent`], returning
/// `None` if any size addition overflows `usize`.
pub fn checked_estimate_sync_event_bytes(ev: &SyncBatchEvent) -> Option<usize> {
    std::mem::size_of::<SyncBatchEvent>().checked_add(checked_sync_event_heap_bytes(ev)?)
}

pub(crate) fn checked_sync_event_heap_bytes(ev: &SyncBatchEvent) -> Option<usize> {
    let mut total = add_checked(ev.sync_uuid.capacity(), ev.hlc_clock.capacity())?;

    if let Some(clip) = &ev.clip {
        for len in [
            clip.content_hash.capacity(),
            clip.detected_lang.as_ref().map_or(0, String::capacity),
            clip.preview_text.capacity(),
            clip.search_text.capacity(),
            clip.pinyin_index.capacity(),
            clip.ocr_text.capacity(),
            clip.alias.capacity(),
            clip.derived_text.as_ref().map_or(0, String::capacity),
            clip.group_name.as_ref().map_or(0, String::capacity),
            clip.meta_json.capacity(),
            clip.tags
                .capacity()
                .checked_mul(std::mem::size_of::<String>())?,
            clip.formats
                .capacity()
                .checked_mul(std::mem::size_of::<cbx_storage::SyncFormatPayload>())?,
        ] {
            total = add_checked(total, len)?;
        }
        for tag in &clip.tags {
            total = add_checked(total, tag.capacity())?;
        }
        for fmt in &clip.formats {
            total = add_checked(total, fmt.format_name.capacity())?;
            total = add_checked(total, fmt.inline_data.as_ref().map_or(0, Vec::capacity))?;
            total = add_checked(total, fmt.blob_hash.as_ref().map_or(0, String::capacity))?;
        }
    }

    if let Some(group_op) = &ev.group_op {
        match group_op {
            cbx_storage::SyncGroupOp::Create { name }
            | cbx_storage::SyncGroupOp::Delete { name } => {
                total = add_checked(total, name.capacity())?;
            }
            cbx_storage::SyncGroupOp::Rename { from_name, to_name } => {
                total = add_checked(total, from_name.capacity())?;
                total = add_checked(total, to_name.capacity())?;
            }
        }
    }

    Some(total)
}

/// Computes the conservative held-memory byte cost of a slice of [`SyncBatchEvent`]s, returning
/// `None` on `usize` overflow.
pub fn checked_estimate_sync_events_bytes(events: &[SyncBatchEvent]) -> Option<usize> {
    let mut total = std::mem::size_of::<Vec<SyncBatchEvent>>();
    for ev in events {
        let ev_bytes = checked_estimate_sync_event_bytes(ev)?;
        total = add_checked(total, ev_bytes)?;
    }
    Some(total)
}

/// Computes the conservative held-memory byte cost of one [`PulledPeerBatch`], returning `None`
/// on `usize` overflow.
pub fn checked_estimate_pulled_batch_bytes(batch: &PulledPeerBatch) -> Option<usize> {
    let mut total = std::mem::size_of::<PulledPeerBatch>();
    total = add_checked(total, batch.peer_node_id.capacity())?;
    total = add_checked(
        total,
        batch
            .events
            .capacity()
            .checked_mul(std::mem::size_of::<SyncBatchEvent>())?,
    )?;
    for ev in &batch.events {
        let ev_bytes = checked_sync_event_heap_bytes(ev)?;
        total = add_checked(total, ev_bytes)?;
    }
    Some(total)
}

/// Computes the held-memory byte cost of one candidate peer fingerprint map entry.
pub fn checked_estimate_fingerprint_entry_bytes(
    peer_id: &str,
    fp: Option<&CachedNodeFingerprint>,
) -> Option<usize> {
    let mut total = std::mem::size_of::<(String, Option<CachedNodeFingerprint>)>();
    total = add_checked(total, peer_id.len())?;
    if let Some(meta) = fp {
        if let Some(ref etag) = meta.etag {
            total = add_checked(total, etag.len())?;
        }
        if let Some(ref lm) = meta.last_modified {
            total = add_checked(total, lm.len())?;
        }
    }
    Some(total)
}

/// Computes the conservative held-memory byte cost of an entire [`SyncCommitPlan`], covering the
/// plan header, every pulled peer batch, every event/string/inline payload, and every candidate
/// peer fingerprint entry. Returns `None` if any arithmetic overflows `usize`.
pub fn checked_estimate_sync_commit_plan_bytes(plan: &SyncCommitPlan) -> Option<usize> {
    let mut total = std::mem::size_of::<SyncCommitPlan>();
    for batch in &plan.pulled_batches {
        let batch_bytes = checked_estimate_pulled_batch_bytes(batch)?;
        total = add_checked(total, batch_bytes)?;
    }
    for peer_id in plan.replay_skipped_peers.keys() {
        total = add_checked(total, replay_cursor_bytes(peer_id)?)?;
    }
    for (peer_id, fp) in &plan.candidate_peer_fingerprints {
        let fp_bytes = checked_estimate_fingerprint_entry_bytes(peer_id, fp.as_ref())?;
        total = add_checked(total, fp_bytes)?;
    }
    Some(total)
}

fn replay_cursor_bytes(peer_id: &str) -> Option<usize> {
    add_checked(std::mem::size_of::<(String, i64)>(), peer_id.len())
}

/// Returns [`checked_estimate_sync_commit_plan_bytes`] or `usize::MAX` as an explicit rejection
/// sentinel whenever the size calculation overflows.
pub fn estimate_sync_commit_plan_bytes_or_overflow(plan: &SyncCommitPlan) -> usize {
    checked_estimate_sync_commit_plan_bytes(plan).unwrap_or(usize::MAX)
}

/// Checked addition helper returning `usize::MAX` on overflow for budget accounting gates.
pub fn checked_budget_sum(parts: &[usize]) -> Option<usize> {
    let mut total = 0usize;
    for &part in parts {
        total = total.checked_add(part)?;
    }
    Some(total)
}

/// Stage-2 pull-stage byte-budget tracker that keeps in-memory staged batches bounded before
/// handing a [`SyncCommitPlan`] off to Stage 3.
pub(crate) struct PullBudgetTracker {
    max_bytes: usize,
    staged_bytes: usize,
    fingerprint_bytes: usize,
    truncated: bool,
}

impl PullBudgetTracker {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            staged_bytes: std::mem::size_of::<SyncCommitPlan>(),
            fingerprint_bytes: 0,
            truncated: false,
        }
    }

    /// Attempts to admit one pulled peer batch into the in-memory commit plan.
    ///
    /// - Returns `Ok(true)` when the batch fits within `max_bytes`.
    /// - Returns `Ok(false)` (marking `truncated = true`) when at least one earlier batch has
    ///   already been admitted and adding this batch would exceed `max_bytes`; the caller stops
    ///   pulling and commits the admitted prefix while leaving the remaining batches for the next
    ///   sync cycle.
    /// - Returns `Err(SyncError::PayloadBudgetExceeded)` when this single indivisible batch (or
    ///   an overflowed estimate) cannot fit even into an empty plan.
    pub(crate) fn try_admit_batch(
        &mut self,
        batch: &PulledPeerBatch,
        made_progress: bool,
    ) -> Result<bool, SyncError> {
        self.try_admit_progress(checked_estimate_pulled_batch_bytes(batch), made_progress)
    }

    pub(crate) fn try_admit_replay_cursor(
        &mut self,
        peer_id: &str,
        made_progress: bool,
    ) -> Result<bool, SyncError> {
        self.try_admit_progress(replay_cursor_bytes(peer_id), made_progress)
    }

    fn try_admit_progress(
        &mut self,
        bytes: Option<usize>,
        made_progress: bool,
    ) -> Result<bool, SyncError> {
        let next_total = bytes.and_then(|bytes| self.staged_bytes.checked_add(bytes));
        match next_total {
            Some(total) if total <= self.max_bytes => {
                self.staged_bytes = total;
                Ok(true)
            }
            overflow_or_exceeded => {
                if !made_progress {
                    return Err(SyncError::PayloadBudgetExceeded {
                        estimated_bytes: overflow_or_exceeded.unwrap_or(usize::MAX),
                        max_bytes: self.max_bytes,
                    });
                }
                self.truncated = true;
                Ok(false)
            }
        }
    }

    /// Admits a candidate peer fingerprint entry only when it fits within `max_bytes`.
    pub(crate) fn try_admit_fingerprint(
        &mut self,
        peer_id: &str,
        fp: Option<&CachedNodeFingerprint>,
    ) -> bool {
        let Some(fp_bytes) = checked_estimate_fingerprint_entry_bytes(peer_id, fp) else {
            return false;
        };
        let Some(next) = self.staged_bytes.checked_add(fp_bytes) else {
            return false;
        };
        if next > self.max_bytes {
            return false;
        }
        self.staged_bytes = next;
        self.fingerprint_bytes += fp_bytes;
        true
    }

    pub(crate) fn discard_fingerprints(&mut self) {
        self.staged_bytes -= self.fingerprint_bytes;
        self.fingerprint_bytes = 0;
    }

    pub(crate) fn is_truncated(&self) -> bool {
        self.truncated
    }

    pub(crate) fn truncate(&mut self) {
        self.truncated = true;
    }

    pub(crate) fn event_decode_remaining(&self) -> usize {
        self.max_bytes.saturating_sub(self.staged_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_budget_sum_detects_usize_overflow() {
        assert_eq!(checked_budget_sum(&[100, 200, 300]), Some(600));
        assert_eq!(checked_budget_sum(&[usize::MAX - 4, 5]), None);
    }

    #[test]
    fn pull_budget_tracker_rejects_indivisible_unit_and_truncates_cumulative_batches() {
        let make_batch = |peer: &str, seq: i64, size: usize| PulledPeerBatch {
            peer_node_id: peer.to_owned(),
            max_seq: seq,
            is_group_clock_replay: false,
            events: vec![SyncBatchEvent {
                sync_uuid: format!("u-{seq}"),
                op_kind: cbx_domain::SyncOpKind::Upsert,
                hlc_clock: "0000000000001-0000-node".to_owned(),
                created_at_ms: 1,
                clip: Some(cbx_storage::SyncClipEnvelope {
                    kind: cbx_domain::ClipKind::Text,
                    content_hash: "h".repeat(64),
                    subtype: cbx_domain::SmartSubtype::Plain,
                    detected_lang: None,
                    preview_text: "x".repeat(size),
                    search_text: String::new(),
                    pinyin_index: String::new(),
                    ocr_text: String::new(),
                    alias: String::new(),
                    derived_text: None,
                    group_name: None,
                    tags: Vec::new(),
                    is_favorite: false,
                    pin_order: None,
                    meta_json: "{}".to_owned(),
                    created_at: 1,
                    updated_at: 1,
                    formats: Vec::new(),
                }),
                group_op: None,
            }],
        };

        let unit = make_batch("peer-a", 1, 1024);
        let exact = std::mem::size_of::<SyncCommitPlan>()
            + checked_estimate_pulled_batch_bytes(&unit).unwrap_or(0);

        let mut exact_tracker = PullBudgetTracker::new(exact);
        assert_eq!(exact_tracker.try_admit_batch(&unit, false), Ok(true));

        let mut under_tracker = PullBudgetTracker::new(exact - 1);
        assert!(matches!(
            under_tracker.try_admit_batch(&unit, false),
            Err(SyncError::PayloadBudgetExceeded { .. })
        ));

        let mut multi_tracker = PullBudgetTracker::new(exact + 10);
        assert_eq!(multi_tracker.try_admit_batch(&unit, false), Ok(true));
        let second = make_batch("peer-b", 1, 1024);
        assert_eq!(multi_tracker.try_admit_batch(&second, true), Ok(false));
        assert!(multi_tracker.is_truncated());
    }
}
