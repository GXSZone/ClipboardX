//! Immutable lock-free UI render snapshots published via [`ArcSwap`].
//!
//! Snapshots hold only lightweight row projections ([`ClipRowMeta`], [`Group`], and
//! password-free [`VaultRowMeta`]) so the UI thread renders at 120Hz/144Hz without
//! locking SQLite or retaining plaintext vault secrets in memory.

use std::sync::Arc;

use arc_swap::{ArcSwap, Guard};
use cbx_model::{
    ClipRowMeta, FilterTab, Group, GroupId, PendingEvictionStats, TagSummary, VaultRowMeta,
};

/// Immutable UI render state atomically published by [`crate::actor::CoreEngine`] after each mutation.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderSnapshot {
    pub revision: u64,
    pub active_tab: FilterTab,
    pub active_group_id: Option<GroupId>,
    pub search_query: Arc<str>,
    pub active_app: Option<Arc<str>>,
    pub clips: Arc<[ClipRowMeta]>,
    pub groups: Arc<[Group]>,
    pub all_tags: Arc<[TagSummary]>,
    pub pending_eviction: PendingEvictionStats,
    pub vault_rows: Arc<[VaultRowMeta]>,
    pub vault_exists: bool,
    pub vault_has_passphrase: bool,
    pub vault_unlocked: bool,
    pub total_clip_count: u64,
    pub hot_resident_count: usize,
}

impl Default for RenderSnapshot {
    fn default() -> Self {
        Self::empty()
    }
}

impl RenderSnapshot {
    /// Returns an empty initial snapshot with revision `0` and zero secret rows.
    pub fn empty() -> Self {
        Self {
            revision: 0,
            active_tab: FilterTab::All,
            active_group_id: None,
            search_query: Arc::from(""),
            active_app: None,
            clips: Arc::from([]),
            groups: Arc::from([]),
            all_tags: Arc::from([]),
            pending_eviction: PendingEvictionStats::default(),
            vault_rows: Arc::from([]),
            vault_exists: false,
            vault_has_passphrase: false,
            vault_unlocked: false,
            total_clip_count: 0,
            hot_resident_count: 0,
        }
    }
}

/// Wait-free read handle shared with UI views for zero-contention [`RenderSnapshot`] access.
#[derive(Clone, Debug)]
pub struct SnapshotReadHandle(Arc<ArcSwap<RenderSnapshot>>);

impl SnapshotReadHandle {
    pub fn new(inner: Arc<ArcSwap<RenderSnapshot>>) -> Self {
        Self(inner)
    }

    pub fn from_snapshot(initial: RenderSnapshot) -> Self {
        Self(Arc::new(ArcSwap::from_pointee(initial)))
    }

    /// Loads a temporary wait-free guard pointing to the latest [`RenderSnapshot`].
    pub fn load(&self) -> Guard<Arc<RenderSnapshot>> {
        self.0.load()
    }

    /// Loads a cloned `Arc<RenderSnapshot>` suitable for retaining across UI frames.
    pub fn load_full(&self) -> Arc<RenderSnapshot> {
        self.0.load_full()
    }

    /// Returns the monotonic revision number of the currently published snapshot.
    pub fn revision(&self) -> u64 {
        self.0.load().revision
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_read_handle_reflects_atomic_swaps() {
        let cell = Arc::new(ArcSwap::from_pointee(RenderSnapshot::empty()));
        let handle = SnapshotReadHandle::new(Arc::clone(&cell));
        assert_eq!(handle.revision(), 0);
        assert!(handle.load().clips.is_empty());

        let mut next = RenderSnapshot::empty();
        next.revision = 7;
        next.active_tab = FilterTab::Code;
        next.search_query = Arc::from("fn main");
        cell.store(Arc::new(next));

        let loaded = handle.load_full();
        assert_eq!(loaded.revision, 7);
        assert_eq!(loaded.active_tab, FilterTab::Code);
        assert_eq!(&*loaded.search_query, "fn main");
    }
}
