//! Bounded, time-expiring, byte-budgeted, epoch-scoped in-memory LIFO undo stack for deleted
//! clipboard history entries.
//!
//! Ownership of deleted clip payloads lives exclusively here (never inside command deduplication
//! receipts), enforcing per-batch and aggregate memory ceilings across text, inline formats,
//! captured CAS blobs, and thumbnails, and clearing immediately on expiry, dataset switch, vault
//! lock/epoch transition, or privacy tightening.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use cbx_domain::{DatasetEpoch, DeletedClipSnapshot, PrivacyEpoch, VaultEpoch};

/// Maximum number of delete batches retained in the in-memory undo stack.
pub(crate) const UNDO_MAX_BATCHES: usize = 10;

/// Time-to-live for each undoable delete batch (`30s`).
pub(crate) const UNDO_TTL: Duration = Duration::from_secs(30);

/// Maximum encrypted CAS blob payload size (`16 MiB`) captured into the in-memory undo buffer.
pub(crate) const UNDO_MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

/// Maximum total resident bytes (`32 MiB`) permitted for a single undo batch across all snapshots.
pub(crate) const UNDO_MAX_SINGLE_BATCH_BYTES: usize = 32 * 1024 * 1024;

/// Maximum aggregate resident bytes (`64 MiB`) permitted across the entire undo stack.
pub(crate) const UNDO_MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;

/// Epoch tuple authorizing a captured undo batch; any change in dataset, vault, or privacy epoch
/// invalidates and clears the retained payload immediately.
pub(crate) type UndoAuthEpochs = (DatasetEpoch, VaultEpoch, PrivacyEpoch);

/// Explicit count, byte, and lifetime budget governing [`DeletedClipUndoStack`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UndoStackBudget {
    pub(crate) max_batches: usize,
    pub(crate) max_single_batch_bytes: usize,
    pub(crate) max_total_bytes: usize,
    pub(crate) ttl: Duration,
}

impl Default for UndoStackBudget {
    fn default() -> Self {
        Self {
            max_batches: UNDO_MAX_BATCHES,
            max_single_batch_bytes: UNDO_MAX_SINGLE_BATCH_BYTES,
            max_total_bytes: UNDO_MAX_TOTAL_BYTES,
            ttl: UNDO_TTL,
        }
    }
}

/// A single undoable deletion batch representing one deleted clip or a multi-select bulk deletion.
#[derive(Debug, Clone)]
pub(crate) struct UndoBatch {
    pub(crate) items: Vec<DeletedClipSnapshot>,
    pub(crate) total_bytes: usize,
    pub(crate) deleted_at: Instant,
    pub(crate) auth_epochs: UndoAuthEpochs,
}

impl UndoBatch {
    pub(crate) fn new(
        items: Vec<DeletedClipSnapshot>,
        deleted_at: Instant,
        auth_epochs: UndoAuthEpochs,
    ) -> Self {
        let total_bytes = items.iter().fold(0usize, |acc, snap| {
            acc.saturating_add(snap.estimated_bytes())
        });
        Self {
            items,
            total_bytes,
            deleted_at,
            auth_epochs,
        }
    }

    pub(crate) fn is_expired_at(&self, now: Instant, ttl: Duration) -> bool {
        now.saturating_duration_since(self.deleted_at) > ttl
    }
}

/// Bounded, time-expiring, byte-budgeted, epoch-scoped in-memory LIFO undo stack for deleted
/// clipboard history entries.
#[derive(Debug)]
pub(crate) struct DeletedClipUndoStack {
    budget: UndoStackBudget,
    entries: VecDeque<UndoBatch>,
    resident_bytes: usize,
    peak_bytes: usize,
}

impl Default for DeletedClipUndoStack {
    fn default() -> Self {
        Self::new()
    }
}

impl DeletedClipUndoStack {
    pub(crate) fn new() -> Self {
        Self::with_budget(UndoStackBudget::default())
    }

    pub(crate) fn with_budget(budget: UndoStackBudget) -> Self {
        Self {
            budget,
            entries: VecDeque::new(),
            resident_bytes: 0,
            peak_bytes: 0,
        }
    }

    /// Removes all entries older than `budget.ttl` relative to `now`, releasing their memory.
    pub(crate) fn prune_expired_at(&mut self, now: Instant) {
        let ttl = self.budget.ttl;
        let mut retained_bytes = 0usize;
        self.entries.retain(|batch| {
            let keep = !batch.is_expired_at(now, ttl);
            if keep {
                retained_bytes = retained_bytes.saturating_add(batch.total_bytes);
            }
            keep
        });
        self.resident_bytes = retained_bytes;
    }

    /// Clears any retained undo batches whose dataset, vault, or privacy epoch no longer matches
    /// `live_epochs`, releasing all payload memory immediately.
    pub(crate) fn invalidate_for_epochs(&mut self, live_epochs: UndoAuthEpochs) -> usize {
        let before = self.entries.len();
        let mut retained_bytes = 0usize;
        self.entries.retain(|batch| {
            let keep = batch.auth_epochs == live_epochs;
            if keep {
                retained_bytes = retained_bytes.saturating_add(batch.total_bytes);
            }
            keep
        });
        self.resident_bytes = retained_bytes;
        before.saturating_sub(self.entries.len())
    }

    /// Prunes expired entries and invalidates any batches outside `live_epochs`.
    pub(crate) fn prune_and_invalidate_at(&mut self, now: Instant, live_epochs: UndoAuthEpochs) {
        self.prune_expired_at(now);
        let _ = self.invalidate_for_epochs(live_epochs);
    }

    /// Drops every retained undo batch immediately and resets resident bytes to zero.
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.resident_bytes = 0;
    }

    /// Pushes a non-empty deletion batch if it fits within `max_single_batch_bytes`, pruning
    /// expired/stale batches and evicting oldest batches until both count and aggregate byte
    /// ceilings are satisfied. Returns `true` if retained, `false` if empty or rejected for
    /// exceeding the single-batch byte ceiling.
    pub(crate) fn push_at(&mut self, batch: UndoBatch, now: Instant) -> bool {
        if batch.items.is_empty() {
            return false;
        }
        self.prune_and_invalidate_at(now, batch.auth_epochs);
        if batch.total_bytes > self.budget.max_single_batch_bytes
            || batch.total_bytes > self.budget.max_total_bytes
        {
            return false;
        }
        while self.entries.len() >= self.budget.max_batches
            || self.resident_bytes.saturating_add(batch.total_bytes) > self.budget.max_total_bytes
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.resident_bytes = self.resident_bytes.saturating_sub(evicted.total_bytes);
            } else {
                break;
            }
        }
        self.resident_bytes = self.resident_bytes.saturating_add(batch.total_bytes);
        self.peak_bytes = self.peak_bytes.max(self.resident_bytes);
        self.entries.push_back(batch);
        true
    }

    /// Borrows the most recent non-expired deletion batch authorized under `live_epochs` without
    /// discarding it before the authoritative restore receipt settles.
    pub(crate) fn peek_valid_at(
        &mut self,
        now: Instant,
        live_epochs: UndoAuthEpochs,
    ) -> Option<&UndoBatch> {
        self.prune_and_invalidate_at(now, live_epochs);
        self.entries.back()
    }

    /// Reconciles the top pending undo batch against a terminal restore outcome:
    /// - Removes the batch when `remaining_items` is empty.
    /// - Replaces the top batch in place with only the uncompleted `remaining_items` (keeping its
    ///   original `deleted_at` and `auth_epochs` and updating `resident_bytes` accurately) so
    ///   subsequent retries re-attempt only remaining eligible items without replaying completed ones.
    pub(crate) fn reconcile_top_after_restore(
        &mut self,
        original_deleted_at: Instant,
        remaining_items: Vec<DeletedClipSnapshot>,
        now: Instant,
        live_epochs: UndoAuthEpochs,
    ) {
        self.prune_and_invalidate_at(now, live_epochs);
        let Some(top) = self.entries.back() else {
            return;
        };
        if top.deleted_at != original_deleted_at {
            return;
        }
        if let Some(removed) = self.entries.pop_back() {
            self.resident_bytes = self.resident_bytes.saturating_sub(removed.total_bytes);
        }
        if !remaining_items.is_empty() {
            let trimmed = UndoBatch::new(remaining_items, original_deleted_at, live_epochs);
            if !trimmed.is_expired_at(now, self.budget.ttl)
                && trimmed.total_bytes <= self.budget.max_single_batch_bytes
                && self.resident_bytes.saturating_add(trimmed.total_bytes)
                    <= self.budget.max_total_bytes
            {
                self.resident_bytes = self.resident_bytes.saturating_add(trimmed.total_bytes);
                self.peak_bytes = self.peak_bytes.max(self.resident_bytes);
                self.entries.push_back(trimmed);
            }
        }
    }

    /// Pops the most recent non-expired deletion batch authorized under `live_epochs`.
    #[cfg(test)]
    pub(crate) fn pop_valid_at(
        &mut self,
        now: Instant,
        live_epochs: UndoAuthEpochs,
    ) -> Option<UndoBatch> {
        self.prune_and_invalidate_at(now, live_epochs);
        let popped = self.entries.pop_back()?;
        self.resident_bytes = self.resident_bytes.saturating_sub(popped.total_bytes);
        Some(popped)
    }

    /// Returns `true` when at least one non-expired deletion batch authorized under `live_epochs`
    /// is available to restore.
    pub(crate) fn has_valid_at(&mut self, now: Instant, live_epochs: UndoAuthEpochs) -> bool {
        self.prune_and_invalidate_at(now, live_epochs);
        !self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) const fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    #[cfg(test)]
    pub(crate) const fn peak_bytes(&self) -> usize {
        self.peak_bytes
    }
}

#[cfg(test)]
mod tests {
    use cbx_domain::{ClipItem, ClipItemId, ClipKind, ClipSummary, SmartSubtype};

    use super::*;

    const EPOCHS_A: UndoAuthEpochs = (DatasetEpoch(1), VaultEpoch(1), PrivacyEpoch(1));

    fn sample_snapshot_with_payload(
        id: i64,
        text_len: usize,
        blob_len: usize,
        thumb_len: usize,
    ) -> DeletedClipSnapshot {
        DeletedClipSnapshot {
            item: ClipItem {
                summary: ClipSummary {
                    id: ClipItemId(id),
                    content_hash: format!("hash-{id}"),
                    kind: if blob_len > 0 {
                        ClipKind::Image
                    } else {
                        ClipKind::Text
                    },
                    subtype: SmartSubtype::Plain,
                    detected_lang: None,
                    preview_text: format!("clip-{id}"),
                    alias: String::new(),
                    ocr_text: String::new(),
                    thumb_ref: (thumb_len > 0).then(|| format!("thumb-{id}")),
                    source_app_name: Some("Editor".to_owned()),
                    is_favorite: id % 2 == 0,
                    pin_order: (id == 1).then_some(10),
                    group_id: None,
                    use_count: 1,
                    byte_size: (text_len + blob_len) as u64,
                    meta_json: "{}".to_owned(),
                    created_at_ms: 1_000 + id,
                    updated_at_ms: 2_000 + id,
                    sync_uuid: String::new(),
                    derived_text: None,
                    has_native_formats: blob_len > 0,
                    tags: Vec::new(),
                    match_snippet: None,
                },
                full_text: "x".repeat(text_len),
                formats: Vec::new(),
            },
            formats: Vec::new(),
            format_blobs: if blob_len > 0 {
                vec![(format!("hash-{id}"), vec![0xAB; blob_len])]
            } else {
                Vec::new()
            },
            thumb_bytes: (thumb_len > 0).then(|| vec![0xCD; thumb_len]),
        }
    }

    fn sample_snapshot(id: i64, alias: &str) -> DeletedClipSnapshot {
        let mut snap = sample_snapshot_with_payload(id, 8, 0, 0);
        snap.item.summary.alias = alias.to_owned();
        snap
    }

    #[test]
    fn undo_stack_enforces_ten_entry_capacity_and_lifo_order() {
        let mut stack = DeletedClipUndoStack::new();
        let t0 = Instant::now();
        for i in 1..=12_i64 {
            let at = t0 + Duration::from_secs(i as u64);
            assert!(stack.push_at(
                UndoBatch::new(vec![sample_snapshot(i, "note")], at, EPOCHS_A),
                at
            ));
        }
        assert_eq!(stack.len(), UNDO_MAX_BATCHES);
        let check_at = t0 + Duration::from_secs(15);
        let mut popped_ids = Vec::new();
        while let Some(batch) = stack.pop_valid_at(check_at, EPOCHS_A) {
            assert_eq!(batch.items.len(), 1);
            popped_ids.push(batch.items[0].item.summary.id.0);
        }
        assert_eq!(popped_ids, vec![12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
        assert_eq!(stack.resident_bytes(), 0);
    }

    #[test]
    fn undo_stack_expires_batches_after_thirty_seconds_ttl() {
        let mut stack = DeletedClipUndoStack::new();
        let t0 = Instant::now();
        assert!(stack.push_at(
            UndoBatch::new(vec![sample_snapshot(1, "old")], t0, EPOCHS_A),
            t0
        ));
        let t20 = t0 + Duration::from_secs(20);
        assert!(stack.push_at(
            UndoBatch::new(vec![sample_snapshot(2, "fresh")], t20, EPOCHS_A),
            t20
        ));

        let t31 = t0 + Duration::from_secs(31);
        assert!(stack.has_valid_at(t31, EPOCHS_A));
        let popped = stack.pop_valid_at(t31, EPOCHS_A);
        assert_eq!(
            popped.map(|b| b.items[0].item.summary.id.0),
            Some(2),
            "expired 31s-old batch must be dropped while 11s-old batch remains valid"
        );
        assert!(stack.pop_valid_at(t31, EPOCHS_A).is_none());
        assert_eq!(stack.resident_bytes(), 0);
    }

    #[test]
    fn counterexample_undo_stack_enforces_single_batch_and_aggregate_byte_ceilings() {
        let budget = UndoStackBudget {
            max_batches: 10,
            max_single_batch_bytes: 64 * 1024,
            max_total_bytes: 128 * 1024,
            ttl: Duration::from_secs(30),
        };
        let mut stack = DeletedClipUndoStack::with_budget(budget);
        let t0 = Instant::now();

        // Single batch exceeding `max_single_batch_bytes` (text + image + thumb) must be rejected.
        let oversized = sample_snapshot_with_payload(99, 16 * 1024, 48 * 1024, 8 * 1024);
        assert!(!stack.push_at(UndoBatch::new(vec![oversized], t0, EPOCHS_A), t0));
        assert_eq!(stack.len(), 0);
        assert_eq!(stack.resident_bytes(), 0);

        // Push 4 batches of ~40 KiB each into a 128 KiB total budget: oldest batches must evict
        // so resident and peak bytes never exceed `max_total_bytes`.
        for i in 1..=4_i64 {
            let snap = sample_snapshot_with_payload(i, 8 * 1024, 24 * 1024, 8 * 1024);
            let at = t0 + Duration::from_secs(i as u64);
            assert!(stack.push_at(UndoBatch::new(vec![snap], at, EPOCHS_A), at));
            assert!(stack.resident_bytes() <= budget.max_total_bytes);
            assert!(stack.peak_bytes() <= budget.max_total_bytes);
        }
        assert!(stack.len() <= 3);
        assert!(stack.peak_bytes() <= budget.max_total_bytes);
    }

    #[test]
    fn counterexample_dataset_vault_and_privacy_epoch_changes_zero_undo_stack() {
        let t0 = Instant::now();
        for next_epochs in [
            (DatasetEpoch(2), VaultEpoch(1), PrivacyEpoch(1)),
            (DatasetEpoch(1), VaultEpoch(2), PrivacyEpoch(1)),
            (DatasetEpoch(1), VaultEpoch(1), PrivacyEpoch(2)),
        ] {
            let mut stack = DeletedClipUndoStack::new();
            let snap = sample_snapshot_with_payload(7, 4096, 16384, 2048);
            assert!(stack.push_at(UndoBatch::new(vec![snap], t0, EPOCHS_A), t0));
            assert!(stack.resident_bytes() > 0);
            assert!(!stack.has_valid_at(t0 + Duration::from_secs(1), next_epochs));
            assert_eq!(stack.len(), 0);
            assert_eq!(stack.resident_bytes(), 0);
            assert!(
                stack
                    .pop_valid_at(t0 + Duration::from_secs(1), next_epochs)
                    .is_none()
            );
        }

        // Valid authorization retains normal undo restoration.
        let mut valid_stack = DeletedClipUndoStack::new();
        let snap = sample_snapshot_with_payload(8, 1024, 0, 0);
        assert!(valid_stack.push_at(UndoBatch::new(vec![snap], t0, EPOCHS_A), t0));
        assert!(valid_stack.has_valid_at(t0 + Duration::from_secs(2), EPOCHS_A));
        let restored = valid_stack.pop_valid_at(t0 + Duration::from_secs(2), EPOCHS_A);
        assert_eq!(restored.map(|b| b.items[0].item.summary.id.0), Some(8));
        assert_eq!(valid_stack.resident_bytes(), 0);
    }

    #[test]
    fn counterexample_undo_stack_retains_only_remaining_items_after_partial_restore() {
        let mut stack = DeletedClipUndoStack::new();
        let t0 = Instant::now();
        let items = vec![
            sample_snapshot(1, "a"),
            sample_snapshot(2, "b"),
            sample_snapshot(3, "c"),
            sample_snapshot(4, "d"),
        ];
        assert!(stack.push_at(UndoBatch::new(items.clone(), t0, EPOCHS_A), t0));
        let full_bytes = stack.resident_bytes();

        // Peeking preserves the batch while the restore command is in flight.
        let peeked = stack.peek_valid_at(t0 + Duration::from_secs(1), EPOCHS_A);
        assert_eq!(peeked.map(|b| b.items.len()), Some(4));

        // Partial restore completed items 1 & 2, leaving items 3 & 4 for follow-up retry.
        stack.reconcile_top_after_restore(
            t0,
            vec![items[2].clone(), items[3].clone()],
            t0 + Duration::from_secs(2),
            EPOCHS_A,
        );
        assert_eq!(stack.len(), 1);
        assert!(stack.resident_bytes() < full_bytes);
        let remaining_ids: Vec<i64> = stack
            .peek_valid_at(t0 + Duration::from_secs(3), EPOCHS_A)
            .map(|b| b.items.iter().map(|s| s.item.summary.id.0).collect())
            .unwrap_or_default();
        assert_eq!(remaining_ids, vec![3, 4]);

        // Completing the remaining items clears the batch and resets resident bytes to zero.
        stack.reconcile_top_after_restore(t0, Vec::new(), t0 + Duration::from_secs(4), EPOCHS_A);
        assert_eq!(stack.len(), 0);
        assert_eq!(stack.resident_bytes(), 0);
    }
}
