//! Bounded, time-expiring in-memory LIFO undo stack for deleted clipboard history entries.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use cbx_engine::DeletedClipSnapshot;

/// Maximum number of delete batches retained in the in-memory undo stack.
pub(crate) const UNDO_MAX_BATCHES: usize = 10;

/// Time-to-live for each undoable delete batch (`30s`).
pub(crate) const UNDO_TTL: Duration = Duration::from_secs(30);

/// Maximum encrypted CAS blob payload size (`16 MiB`) captured into the in-memory undo buffer.
pub(crate) const UNDO_MAX_BLOB_BYTES: usize = 16 * 1024 * 1024;

/// A single undoable deletion batch representing one deleted clip or a multi-select bulk deletion.
#[derive(Debug, Clone)]
pub(crate) struct UndoBatch {
    pub(crate) items: Vec<DeletedClipSnapshot>,
    pub(crate) deleted_at: Instant,
}

impl UndoBatch {
    pub(crate) fn new(items: Vec<DeletedClipSnapshot>, deleted_at: Instant) -> Self {
        Self { items, deleted_at }
    }

    pub(crate) fn is_expired_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.deleted_at) > UNDO_TTL
    }
}

/// Bounded, time-expiring in-memory LIFO undo stack for deleted clipboard history entries
/// (`<= 10` batches, `30s` TTL).
#[derive(Debug, Default)]
pub(crate) struct DeletedClipUndoStack {
    entries: VecDeque<UndoBatch>,
}

impl DeletedClipUndoStack {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Removes all entries older than `UNDO_TTL` relative to `now`.
    pub(crate) fn prune_expired_at(&mut self, now: Instant) {
        self.entries.retain(|batch| !batch.is_expired_at(now));
    }

    /// Pushes a non-empty deletion batch, pruning expired batches and evicting the oldest
    /// batch if capacity (`UNDO_MAX_BATCHES`) would be exceeded.
    pub(crate) fn push_at(&mut self, batch: UndoBatch, now: Instant) {
        if batch.items.is_empty() {
            return;
        }
        self.prune_expired_at(now);
        while self.entries.len() >= UNDO_MAX_BATCHES {
            self.entries.pop_front();
        }
        self.entries.push_back(batch);
    }

    /// Pops the most recent non-expired deletion batch, discarding any expired tail entries.
    pub(crate) fn pop_valid_at(&mut self, now: Instant) -> Option<UndoBatch> {
        self.prune_expired_at(now);
        self.entries.pop_back()
    }

    /// Returns `true` when at least one non-expired deletion batch is available to restore.
    pub(crate) fn has_valid_at(&mut self, now: Instant) -> bool {
        self.prune_expired_at(now);
        !self.entries.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::{ClipItem, ClipItemId, ClipKind, ClipSummary, SmartSubtype};

    use super::*;

    fn sample_snapshot(id: i64, alias: &str) -> DeletedClipSnapshot {
        DeletedClipSnapshot {
            item: ClipItem {
                summary: ClipSummary {
                    id: ClipItemId(id),
                    content_hash: format!("hash-{id}"),
                    kind: ClipKind::Text,
                    subtype: SmartSubtype::Plain,
                    detected_lang: None,
                    preview_text: format!("clip-{id}"),
                    alias: alias.to_owned(),
                    ocr_text: String::new(),
                    thumb_ref: None,
                    source_app_name: Some("Editor".to_owned()),
                    is_favorite: id % 2 == 0,
                    pin_order: (id == 1).then_some(10),
                    group_id: None,
                    use_count: 1,
                    byte_size: 8,
                    meta_json: "{}".to_owned(),
                    created_at_ms: 1_000 + id,
                    updated_at_ms: 2_000 + id,
                    sync_uuid: String::new(),
                    derived_text: None,
                    has_native_formats: false,
                    tags: Vec::new(),
                    match_snippet: None,
                },
                full_text: format!("full-{id}"),
                payload_inline: Some(format!("full-{id}")),
                blob_ref: None,
                formats: Vec::new(),
            },
            blob_bytes: None,
            thumb_bytes: None,
        }
    }

    #[test]
    fn undo_stack_enforces_ten_entry_capacity_and_lifo_order() {
        let mut stack = DeletedClipUndoStack::new();
        let base = Instant::now();
        for i in 1..=12 {
            let at = base + Duration::from_millis(i as u64 * 100);
            stack.push_at(UndoBatch::new(vec![sample_snapshot(i, "note")], at), at);
        }
        assert_eq!(stack.len(), UNDO_MAX_BATCHES);

        let now = base + Duration::from_secs(2);
        let first = stack.pop_valid_at(now);
        assert_eq!(
            first.and_then(|b| b.items.first().map(|s| s.item.summary.id)),
            Some(ClipItemId(12))
        );

        let mut popped_ids = Vec::new();
        while let Some(batch) = stack.pop_valid_at(now) {
            if let Some(snap) = batch.items.first() {
                popped_ids.push(snap.item.summary.id.0);
            }
        }
        // Oldest entries 1 and 2 were evicted when pushing 11 and 12.
        assert_eq!(popped_ids, vec![11, 10, 9, 8, 7, 6, 5, 4, 3]);
    }

    #[test]
    fn undo_stack_expires_batches_after_thirty_seconds_ttl() {
        let mut stack = DeletedClipUndoStack::new();
        let t0 = Instant::now();
        stack.push_at(UndoBatch::new(vec![sample_snapshot(1, "old")], t0), t0);

        let t20 = t0 + Duration::from_secs(20);
        stack.push_at(UndoBatch::new(vec![sample_snapshot(2, "fresh")], t20), t20);

        // At exact 30s boundary, entry 1 remains valid (`> UNDO_TTL` expires).
        assert!(stack.has_valid_at(t0 + Duration::from_secs(30)));
        assert_eq!(stack.len(), 2);

        // At 31s, entry 1 expires while entry 2 (age 11s) remains valid.
        let t31 = t0 + Duration::from_secs(31);
        let popped = stack.pop_valid_at(t31);
        assert_eq!(
            popped.and_then(|b| b.items.first().map(|s| s.item.summary.id)),
            Some(ClipItemId(2))
        );
        assert!(!stack.has_valid_at(t31));
        assert!(stack.pop_valid_at(t31).is_none());

        // Entry 3 also expires once past its 30s window.
        stack.push_at(UndoBatch::new(vec![sample_snapshot(3, "later")], t31), t31);
        assert!(stack.pop_valid_at(t31 + Duration::from_secs(31)).is_none());
    }

    #[test]
    fn undo_stack_ignores_empty_batches_and_preserves_multi_item_batches() {
        let mut stack = DeletedClipUndoStack::new();
        let now = Instant::now();
        stack.push_at(UndoBatch::new(Vec::new(), now), now);
        assert!(!stack.has_valid_at(now));

        stack.push_at(
            UndoBatch::new(
                vec![sample_snapshot(10, "a"), sample_snapshot(11, "b")],
                now,
            ),
            now,
        );
        let batch = stack.pop_valid_at(now);
        assert_eq!(batch.as_ref().map(|b| b.items.len()), Some(2));
    }
}
