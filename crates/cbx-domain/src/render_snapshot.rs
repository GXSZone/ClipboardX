//! Immutable UI render snapshot published by the engine after each mutation.
//!
//! Snapshots hold only lightweight row projections ([`ClipSummary`], [`Group`] and password-free
//! [`VaultRowMeta`]) so the UI renders without locking storage or holding vault secrets.
use std::sync::Arc;

use crate::{
    ClipSummary, FilterTab, Group, GroupId, PendingEvictionStats, TagSummary, VaultRowMeta,
};

/// Immutable UI render state atomically published by [`crate::actor::CoreEngine`] after each mutation.
#[derive(Debug, Clone, PartialEq)]
pub struct RenderSnapshot {
    pub revision: u64,
    pub active_tab: FilterTab,
    pub active_group_id: Option<GroupId>,
    pub search_query: Arc<str>,
    pub active_app: Option<Arc<str>>,
    pub clips: Arc<[ClipSummary]>,
    pub groups: Arc<[Group]>,
    pub all_tags: Arc<[TagSummary]>,
    pub pending_eviction: PendingEvictionStats,
    pub vault_rows: Arc<[VaultRowMeta]>,
    pub vault_exists: bool,
    pub vault_has_passphrase: bool,
    pub vault_unlocked: bool,
    pub total_clip_count: u64,
    pub hot_resident_count: usize,
    /// Non-`None` when `search_query` contained an invalid `/regex/` expression so the UI can
    /// distinguish syntax/size errors from genuine zero-hit searches.
    pub invalid_regex: Option<Arc<str>>,
    /// Non-`None` when publishing the snapshot for the current view filter encountered a storage
    /// error; `clips` is always empty in that case so stale rows from a previous filter cannot be
    /// displayed or activated by shortcuts.
    pub query_error: Option<Arc<str>>,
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
            invalid_regex: None,
            query_error: None,
        }
    }

    /// Returns `true` when this snapshot was published for the exact filter coordinates requested
    /// by the UI (`tab`, `group_id`, and raw `search_query`).
    pub fn matches_query_filter(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        search_query: &str,
    ) -> bool {
        self.active_tab == tab
            && self.active_group_id == group_id
            && &*self.search_query == search_query
    }
}
