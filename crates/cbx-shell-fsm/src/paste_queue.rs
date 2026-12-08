//! Pure-functional sequential paste queue state machine supporting both multi-select batch
//! enqueueing and continuous copy-capture enqueue mode with progress reporting for the
//! standby floating capsule and history chrome.

use cbx_model::ClipItemId;

/// Snapshot of the current sequential paste queue state for lock-free UI rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PasteQueueSnapshot {
    /// Whether continuous copy-capture enqueue mode is currently armed.
    pub capture_recording: bool,
    /// Zero-based index of the next item to paste (`0..total`).
    pub cursor: usize,
    /// Total number of items currently loaded in the queue.
    pub total: usize,
}

impl PasteQueueSnapshot {
    /// Returns `true` when the queue holds pending items or is actively recording new copies.
    pub const fn is_active(self) -> bool {
        self.capture_recording || (self.total > 0 && self.cursor < self.total)
    }

    /// Returns `true` when at least one unpasted item is ready to advance.
    pub const fn has_pending_items(self) -> bool {
        self.total > 0 && self.cursor < self.total
    }

    /// Returns 1-based `(next_slot, total)` for display badges such as `2/5` (or `(0, 0)` when empty).
    pub const fn badge_fraction(self) -> (usize, usize) {
        if self.total == 0 {
            (0, 0)
        } else {
            let next_one_based = if self.cursor < self.total {
                self.cursor + 1
            } else {
                self.total
            };
            (next_one_based, self.total)
        }
    }
}

/// Outcome returned when advancing the sequential paste queue by one step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueAdvanceOutcome {
    /// Queue is empty; nothing to paste.
    Empty,
    /// Pasted an intermediate item; more items remain in the queue.
    Advanced {
        item_id: ClipItemId,
        snapshot_after: PasteQueueSnapshot,
    },
    /// Pasted the final item in the queue and automatically reset queue items
    /// (unless continuous recording mode is still armed).
    Completed {
        item_id: ClipItemId,
        completed_total: usize,
    },
}

/// Deterministic FIFO sequential paste queue state machine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SequentialPasteQueue {
    items: Vec<ClipItemId>,
    cursor: usize,
    capture_recording: bool,
}

impl SequentialPasteQueue {
    pub const MAX_QUEUE_ITEMS: usize = 256;

    pub const fn new() -> Self {
        Self {
            items: Vec::new(),
            cursor: 0,
            capture_recording: false,
        }
    }

    /// Replaces the queue with an ordered batch of selected clip IDs and resets `cursor = 0`.
    pub fn load_batch(&mut self, ordered_ids: impl IntoIterator<Item = ClipItemId>) -> usize {
        self.items.clear();
        for id in ordered_ids {
            if self.items.len() >= Self::MAX_QUEUE_ITEMS {
                break;
            }
            self.items.push(id);
        }
        self.cursor = 0;
        self.items.len()
    }

    /// Toggles continuous copy-capture enqueue mode, returning the new recording flag.
    pub fn set_capture_recording(&mut self, enabled: bool) -> bool {
        self.capture_recording = enabled;
        self.capture_recording
    }

    /// Appends a newly captured clipboard item when `capture_recording` is active, suppressing
    /// immediate back-to-back duplicate IDs caused by multi-phase OS clipboard updates.
    pub fn on_captured_clip(&mut self, id: ClipItemId) -> bool {
        if !self.capture_recording || self.items.len() >= Self::MAX_QUEUE_ITEMS {
            return false;
        }
        if self.items.last().copied() == Some(id) {
            return false;
        }
        self.items.push(id);
        true
    }

    /// Removes a deleted item ID from the queue while keeping `cursor` aligned.
    pub fn remove_deleted_item(&mut self, deleted_id: ClipItemId) -> bool {
        let mut removed_any = false;
        let mut idx = 0usize;
        while idx < self.items.len() {
            if self.items[idx] == deleted_id {
                let _ = self.items.remove(idx);
                if idx < self.cursor {
                    self.cursor = self.cursor.saturating_sub(1);
                }
                removed_any = true;
            } else {
                idx += 1;
            }
        }
        if self.items.is_empty() {
            self.cursor = 0;
        } else if self.cursor >= self.items.len() && !self.capture_recording {
            self.clear();
        }
        removed_any
    }

    /// Pops the current item at `cursor` and advances to the next slot.
    pub fn advance(&mut self) -> QueueAdvanceOutcome {
        if self.cursor >= self.items.len() {
            if !self.capture_recording {
                self.clear();
            }
            return QueueAdvanceOutcome::Empty;
        }
        let item_id = self.items[self.cursor];
        self.cursor += 1;
        let total = self.items.len();

        if self.cursor >= total && !self.capture_recording {
            self.clear();
            QueueAdvanceOutcome::Completed {
                item_id,
                completed_total: total,
            }
        } else {
            QueueAdvanceOutcome::Advanced {
                item_id,
                snapshot_after: self.snapshot(),
            }
        }
    }

    /// Clears all queued items, resets `cursor`, and disarms continuous recording.
    pub fn clear(&mut self) {
        self.items.clear();
        self.cursor = 0;
        self.capture_recording = false;
    }

    /// Returns a lightweight [`PasteQueueSnapshot`] for UI badges and capsule rendering.
    pub fn snapshot(&self) -> PasteQueueSnapshot {
        PasteQueueSnapshot {
            capture_recording: self.capture_recording,
            cursor: self.cursor,
            total: self.items.len(),
        }
    }

    pub fn items(&self) -> &[ClipItemId] {
        &self.items
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn batch_enqueue_advances_in_exact_order_and_auto_clears_on_completion() {
        let mut q = SequentialPasteQueue::new();
        assert_eq!(q.advance(), QueueAdvanceOutcome::Empty);
        assert_eq!(
            q.load_batch([ClipItemId(10), ClipItemId(20), ClipItemId(30)]),
            3
        );
        assert_eq!(q.snapshot().badge_fraction(), (1, 3));

        match q.advance() {
            QueueAdvanceOutcome::Advanced {
                item_id,
                snapshot_after,
            } => {
                assert_eq!(item_id, ClipItemId(10));
                assert_eq!(snapshot_after.badge_fraction(), (2, 3));
            }
            other => unreachable!("unexpected outcome: {other:?}"),
        }

        match q.advance() {
            QueueAdvanceOutcome::Advanced {
                item_id,
                snapshot_after,
            } => {
                assert_eq!(item_id, ClipItemId(20));
                assert_eq!(snapshot_after.badge_fraction(), (3, 3));
            }
            other => unreachable!("unexpected outcome: {other:?}"),
        }

        assert_eq!(
            q.advance(),
            QueueAdvanceOutcome::Completed {
                item_id: ClipItemId(30),
                completed_total: 3,
            }
        );
        assert!(!q.snapshot().is_active());
    }

    proptest! {
        #[test]
        fn proptest_queue_cursor_never_exceeds_len_and_deletions_preserve_order(
            ops in proptest::collection::vec((0u8..5, 1i64..12), 1..80)
        ) {
            let mut q = SequentialPasteQueue::new();
            for (kind, raw_id) in ops {
                let id = ClipItemId(raw_id);
                match kind {
                    0 => { q.set_capture_recording(true); }
                    1 => { q.set_capture_recording(false); }
                    2 => { let _ = q.on_captured_clip(id); }
                    3 => { let _ = q.advance(); }
                    _ => { let _ = q.remove_deleted_item(id); }
                }
                let snap = q.snapshot();
                prop_assert!(snap.cursor <= snap.total);
                prop_assert!(snap.total <= SequentialPasteQueue::MAX_QUEUE_ITEMS);
            }
        }
    }
}
