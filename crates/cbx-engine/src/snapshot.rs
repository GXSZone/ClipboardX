//! Immutable lock-free UI render snapshots published via [`ArcSwap`].
//!
//! Snapshots hold only lightweight row projections ([`ClipRowMeta`], [`Group`], and
//! password-free [`VaultRowMeta`]) so the UI thread renders at 120Hz/144Hz without
//! locking SQLite or retaining plaintext vault secrets in memory.

use cbx_domain::RenderSnapshot;
use std::sync::Arc;

use arc_swap::{ArcSwap, Guard};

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
    use cbx_domain::FilterTab;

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
