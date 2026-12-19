//! Bounded FIFO source-ID tracking and persistent reusable Wayland data-control reader state.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io;
use std::time::Instant;

use super::super::wayland_wire::{
    DC_DEVICE_EVT_DATA_OFFER, DC_DEVICE_EVT_FINISHED, DC_DEVICE_EVT_PRIMARY_SELECTION,
    DC_DEVICE_EVT_SELECTION, DC_OFFER_EVT_OFFER, DataControlProtocolKind, WL_CALLBACK_EVT_DONE,
    WL_DISPLAY_EVT_ERROR, WL_DISPLAY_ID, WlPayloadCursor,
};
use super::linux_imp::{CONNECT_HANDSHAKE_TIMEOUT, WlWireClient};

const MAX_PENDING_READER_OFFERS: usize = 64;

/// Tracks unacknowledged `ext/zwlr_data_control_source_v1` client object IDs in strict FIFO order
/// so hitting `capacity` evicts only the single oldest source ID rather than wiping recent IDs.
pub(super) struct BoundedLiveSourceTracker {
    order: VecDeque<u32>,
    set: HashSet<u32>,
    capacity: usize,
}

impl BoundedLiveSourceTracker {
    pub(super) fn with_capacity(capacity: usize) -> Self {
        let prealloc = capacity.min(64);
        Self {
            order: VecDeque::with_capacity(prealloc),
            set: HashSet::with_capacity(prealloc),
            capacity,
        }
    }

    pub(super) fn insert(&mut self, id: u32) {
        if self.capacity == 0 || id == 0 || self.set.contains(&id) {
            return;
        }
        while self.order.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
        self.order.push_back(id);
        self.set.insert(id);
    }

    pub(super) fn contains(&self, id: u32) -> bool {
        self.set.contains(&id)
    }

    pub(super) fn remove(&mut self, id: u32) {
        if self.set.remove(&id) {
            self.order.retain(|&entry| entry != id);
        }
    }

    pub(super) fn clear(&mut self) {
        self.order.clear();
        self.set.clear();
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.set.len()
    }
}

/// Persistent Wayland data-control reader keeping a single negotiated `WlWireClient` and the
/// latest selection `data_offer` alive across consecutive clipboard probes and MIME reads.
pub(super) struct PersistentNativeReader {
    pub(super) client: WlWireClient,
    pending_order: VecDeque<u32>,
    pending_offers: HashMap<u32, Vec<String>>,
    active_offer: Option<(u32, Vec<String>)>,
}

impl PersistentNativeReader {
    pub(super) fn new(client: WlWireClient) -> Self {
        Self {
            client,
            pending_order: VecDeque::with_capacity(8),
            pending_offers: HashMap::with_capacity(8),
            active_offer: None,
        }
    }

    pub(super) const fn protocol(&self) -> DataControlProtocolKind {
        self.client.selected.protocol
    }

    fn record_pending_offer(&mut self, offer_id: u32) {
        if offer_id == 0 || self.pending_offers.contains_key(&offer_id) {
            return;
        }
        while self.pending_order.len() >= MAX_PENDING_READER_OFFERS {
            if let Some(oldest) = self.pending_order.pop_front() {
                self.pending_offers.remove(&oldest);
                if self.active_offer.as_ref().map(|(id, _)| *id) != Some(oldest) {
                    self.client.destroy_offer(oldest);
                }
            }
        }
        self.pending_order.push_back(offer_id);
        self.pending_offers.insert(offer_id, Vec::new());
    }

    fn drain_all_pending_offers(&mut self, keep_id: Option<u32>) {
        for stale_id in self.pending_order.drain(..) {
            self.pending_offers.remove(&stale_id);
            if Some(stale_id) != keep_id {
                self.client.destroy_offer(stale_id);
            }
        }
        self.pending_offers.clear();
    }

    /// Performs a single lightweight `wl_display.sync` roundtrip on the persistent Wayland socket
    /// to fold all queued `data_offer` / `offer` / `selection` events into `active_offer`.
    pub(super) fn sync_selection(&mut self) -> io::Result<Option<(u32, Vec<String>)>> {
        let sync_id = self.client.send_sync()?;
        let deadline = Instant::now() + CONNECT_HANDSHAKE_TIMEOUT;
        let mut sync_done = false;

        while Instant::now() < deadline {
            let rem = deadline.saturating_duration_since(Instant::now());
            let Some(frame) = self.client.read_next_frame(rem)? else {
                break;
            };
            if frame.object_id == self.client.device_id {
                let mut cur = WlPayloadCursor::new(&frame.payload);
                match frame.opcode {
                    DC_DEVICE_EVT_DATA_OFFER => {
                        if let Ok(offer_id) = cur.take_u32() {
                            self.record_pending_offer(offer_id);
                        }
                    }
                    DC_DEVICE_EVT_SELECTION => {
                        if let Ok(offer_id) = cur.take_u32() {
                            if let Some((prev_id, prev_mimes)) = self.active_offer.take() {
                                if prev_id == offer_id {
                                    self.active_offer = Some((prev_id, prev_mimes));
                                } else {
                                    self.client.destroy_offer(prev_id);
                                }
                            }
                            if offer_id == 0 {
                                self.drain_all_pending_offers(None);
                                self.active_offer = None;
                            } else if self.active_offer.as_ref().map(|(id, _)| *id)
                                != Some(offer_id)
                            {
                                let mimes =
                                    self.pending_offers.remove(&offer_id).unwrap_or_default();
                                self.pending_order.retain(|&id| id != offer_id);
                                self.drain_all_pending_offers(Some(offer_id));
                                self.active_offer = Some((offer_id, mimes));
                            }
                        }
                    }
                    DC_DEVICE_EVT_PRIMARY_SELECTION => {
                        if let Ok(primary_id) = cur.take_u32()
                            && primary_id != 0
                            && self.active_offer.as_ref().map(|(id, _)| *id) != Some(primary_id)
                        {
                            self.pending_offers.remove(&primary_id);
                            self.pending_order.retain(|&id| id != primary_id);
                            self.client.destroy_offer(primary_id);
                        }
                    }
                    DC_DEVICE_EVT_FINISHED => {
                        return Err(io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "Wayland data-control device finished by compositor",
                        ));
                    }
                    _ => {}
                }
            } else if frame.object_id == sync_id && frame.opcode == WL_CALLBACK_EVT_DONE {
                sync_done = true;
                break;
            } else if frame.object_id == WL_DISPLAY_ID && frame.opcode == WL_DISPLAY_EVT_ERROR {
                return Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "Wayland compositor returned protocol error",
                ));
            } else if frame.opcode == DC_OFFER_EVT_OFFER {
                let mut cur = WlPayloadCursor::new(&frame.payload);
                if let Ok(mime) = cur.take_string()
                    && !mime.is_empty()
                {
                    if let Some(mimes) = self.pending_offers.get_mut(&frame.object_id) {
                        mimes.push(mime);
                    } else if let Some((active_id, active_mimes)) = self.active_offer.as_mut()
                        && *active_id == frame.object_id
                    {
                        active_mimes.push(mime);
                    }
                }
            }
        }

        if !sync_done {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Wayland persistent reader sync timed out",
            ));
        }

        Ok(self.active_offer.clone())
    }
}

impl Drop for PersistentNativeReader {
    fn drop(&mut self) {
        if let Some((active_id, _)) = self.active_offer.take() {
            self.client.destroy_offer(active_id);
        }
        self.drain_all_pending_offers(None);
    }
}
