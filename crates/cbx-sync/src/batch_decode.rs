//! Decodes incoming synchronization events incrementally within the commit budget.

use std::fmt;

use cbx_storage::SyncBatchEvent;
use serde::Deserialize;
use serde::de::{Deserializer, SeqAccess, Visitor};
use serde_json::value::RawValue;

use crate::error::SyncError;
use crate::plan_budget::checked_sync_event_heap_bytes;

#[derive(Deserialize)]
pub(crate) struct BorrowedBatch<'a> {
    pub(crate) node_id: String,
    pub(crate) max_seq: i64,
    #[serde(rename = "prev_seq")]
    _prev_seq: i64,
    #[serde(rename = "created_at_ms")]
    _created_at_ms: i64,
    #[serde(borrow)]
    events: &'a RawValue,
}

impl BorrowedBatch<'_> {
    /// Bounds the retained event list before admitting it into the staged plan. Only one
    /// unaccounted event is materialized at a time.
    pub(crate) fn decode_events(
        &self,
        max_bytes: usize,
        groups_only: bool,
    ) -> Result<Vec<SyncBatchEvent>, SyncError> {
        let mut budget_violation = None;
        let mut deserializer = serde_json::Deserializer::from_str(self.events.get());
        let result = deserializer.deserialize_seq(EventListVisitor {
            max_bytes,
            groups_only,
            budget_violation: &mut budget_violation,
        });
        if let Some(estimated_bytes) = budget_violation {
            return Err(SyncError::PayloadBudgetExceeded {
                estimated_bytes,
                max_bytes,
            });
        }
        result.map_err(|err| SyncError::Crypto(format!("corrupt sync batch events: {err}")))
    }
}

struct EventListVisitor<'a> {
    max_bytes: usize,
    groups_only: bool,
    budget_violation: &'a mut Option<usize>,
}

impl<'de> Visitor<'de> for EventListVisitor<'_> {
    type Value = Vec<SyncBatchEvent>;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an array of synchronization events")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut sequence: A) -> Result<Self::Value, A::Error> {
        let slot_bytes = std::mem::size_of::<SyncBatchEvent>();
        let mut events = Vec::new();
        let mut heap_bytes = 0usize;
        while let Some(mut event) = sequence.next_element::<SyncBatchEvent>()? {
            if self.groups_only && event.group_op.is_none() {
                continue;
            }
            if let Some(clip) = &mut event.clip {
                clip.tags.shrink_to_fit();
                clip.formats.shrink_to_fit();
                for format in &mut clip.formats {
                    if let Some(inline) = &mut format.inline_data {
                        inline.shrink_to_fit();
                    }
                }
            }
            heap_bytes = checked_sync_event_heap_bytes(&event)
                .and_then(|bytes| heap_bytes.checked_add(bytes))
                .unwrap_or(usize::MAX);
            let needed = events.len() + 1;
            let available_slots = self.max_bytes.saturating_sub(heap_bytes) / slot_bytes;
            if needed > available_slots {
                *self.budget_violation =
                    Some(heap_bytes.saturating_add(needed.saturating_mul(slot_bytes)));
                return Err(serde::de::Error::custom("sync batch event budget exceeded"));
            }
            if events.capacity() > available_slots {
                events.shrink_to(available_slots);
            } else if events.len() == events.capacity() {
                let target = events
                    .capacity()
                    .saturating_mul(2)
                    .max(8)
                    .min(available_slots);
                events
                    .try_reserve_exact(target - events.len())
                    .map_err(serde::de::Error::custom)?;
            }
            if events.capacity() > available_slots {
                *self.budget_violation =
                    Some(heap_bytes.saturating_add(events.capacity().saturating_mul(slot_bytes)));
                return Err(serde::de::Error::custom("sync batch event budget exceeded"));
            }
            events.push(event);
        }
        events.shrink_to_fit();
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::PulledPeerBatch;
    use crate::plan_budget::checked_estimate_pulled_batch_bytes;

    #[test]
    fn decoder_charges_reserved_slots_and_reuses_them_within_remaining_budget() {
        let event =
            r#"{"sync_uuid":"sample","op_kind":"tombstone","hlc_clock":"test","created_at_ms":1}"#;
        let json = format!(
            r#"{{"node_id":"peer","prev_seq":0,"max_seq":2,"created_at_ms":1,"events":[{event},{event}]}}"#
        );
        let batch: BorrowedBatch<'_> = serde_json::from_str(&json).expect("synthetic batch");
        let slot = std::mem::size_of::<SyncBatchEvent>();
        let event: SyncBatchEvent = serde_json::from_str(event).expect("synthetic event");
        let heap = checked_sync_event_heap_bytes(&event).expect("event cost");
        let exact = 2 * (heap + slot);
        assert!(matches!(
            batch.decode_events(exact - 1, false),
            Err(SyncError::PayloadBudgetExceeded { .. })
        ));
        let exact_events = batch.decode_events(exact, false).expect("fits exactly");
        assert_eq!(exact_events.len(), 2);
        assert_eq!(exact_events.capacity(), 2);
        let roomy = 8 * slot + 2 * heap;
        let mut roomy_batch = PulledPeerBatch {
            peer_node_id: String::new(),
            max_seq: 2,
            is_group_clock_replay: false,
            events: batch
                .decode_events(roomy, false)
                .expect("fits with spare slots"),
        };
        assert_eq!(roomy_batch.events.capacity(), 2);
        roomy_batch.events.reserve_exact(6);
        assert_eq!(
            checked_estimate_pulled_batch_bytes(&roomy_batch),
            Some(std::mem::size_of::<PulledPeerBatch>() + roomy)
        );
    }
}
