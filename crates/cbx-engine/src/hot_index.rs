//! Structure-of-Arrays (SoA) in-memory hot index providing zero-SQLite-I/O category filtering,
//! hybrid search ranking, and protected-item eviction invariants.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{ClipItemId, ClipKind, ClipSummary, FilterTab, GroupId, SmartSubtype};
use cbx_storage_sqlite::SearchCandidate;

use crate::search::{
    SearchContext, columns_match_filter_tab, filter_and_rank_candidates_with_context, parse_query,
};

/// Default soft capacity of [`HotIndex`] before evicting oldest unprotected ordinary entries.
pub const DEFAULT_HOT_INDEX_SOFT_CAP: usize = 5_000;

/// Structure-of-Arrays (SoA) hot resident index accelerating tab/group filtering and search
/// while permanently protecting top-pinned, favorited, and grouped entries from eviction.
#[derive(Debug, Clone)]
pub struct HotIndex {
    ids: Vec<ClipItemId>,
    kinds: Vec<ClipKind>,
    subtypes: Vec<SmartSubtype>,
    is_pinned: Vec<bool>,
    pin_orders: Vec<Option<i64>>,
    group_ids: Vec<Option<GroupId>>,
    updated_at_ms: Vec<i64>,
    candidates: Vec<SearchCandidate>,
    id_to_slot: HashMap<ClipItemId, usize>,
    total_db_count: u64,
    soft_cap: usize,
}

impl HotIndex {
    /// Creates an empty [`HotIndex`] configured with `soft_cap`.
    pub fn new(soft_cap: usize) -> Self {
        Self {
            ids: Vec::new(),
            kinds: Vec::new(),
            subtypes: Vec::new(),
            is_pinned: Vec::new(),
            pin_orders: Vec::new(),
            group_ids: Vec::new(),
            updated_at_ms: Vec::new(),
            candidates: Vec::new(),
            id_to_slot: HashMap::new(),
            total_db_count: 0,
            soft_cap,
        }
    }

    /// Hydrates a [`HotIndex`] from preloaded [`SearchCandidate`] rows, enforcing deduplication
    /// and soft-cap eviction invariants immediately.
    pub fn from_candidates(
        candidates: Vec<SearchCandidate>,
        total_db_count: u64,
        soft_cap: usize,
    ) -> Self {
        let cap_hint = candidates.len();
        let mut index = Self {
            ids: Vec::with_capacity(cap_hint),
            kinds: Vec::with_capacity(cap_hint),
            subtypes: Vec::with_capacity(cap_hint),
            is_pinned: Vec::with_capacity(cap_hint),
            pin_orders: Vec::with_capacity(cap_hint),
            group_ids: Vec::with_capacity(cap_hint),
            updated_at_ms: Vec::with_capacity(cap_hint),
            candidates: Vec::with_capacity(cap_hint),
            id_to_slot: HashMap::with_capacity(cap_hint),
            total_db_count,
            soft_cap,
        };
        for cand in candidates {
            index.push_or_replace_without_evict(cand);
        }
        index.evict_to_soft_cap();
        index
    }

    /// Inserts or updates a [`SearchCandidate`] in place and enforces the soft-cap eviction rule.
    pub fn upsert(&mut self, mut candidate: SearchCandidate) {
        candidate.summary.match_snippet = None;
        self.push_or_replace_without_evict(candidate);
        self.evict_to_soft_cap();
    }

    /// Removes `id` from all SoA columns via `swap_remove`, keeping `id_to_slot` synchronized.
    pub fn remove(&mut self, id: ClipItemId) -> bool {
        let Some(&slot) = self.id_to_slot.get(&id) else {
            return false;
        };
        self.swap_remove_slot(slot);
        true
    }

    /// Removes all unprotected entries (neither top-pinned, nor favorited, nor assigned to a group).
    pub fn clear_unpinned(&mut self) {
        let mut i = self.ids.len();
        while i > 0 {
            i -= 1;
            if self.is_slot_evictable(i) {
                self.swap_remove_slot(i);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn soft_cap(&self) -> usize {
        self.soft_cap
    }

    pub fn total_db_count(&self) -> u64 {
        self.total_db_count
    }

    pub fn set_total_db_count(&mut self, count: u64) {
        self.total_db_count = count;
    }

    /// Returns `true` when every record stored in SQLite is currently resident in [`HotIndex`].
    pub fn is_complete_mirror(&self) -> bool {
        self.len() as u64 >= self.total_db_count
    }

    pub fn contains(&self, id: ClipItemId) -> bool {
        self.id_to_slot.contains_key(&id)
    }

    pub fn get_summary(&self, id: ClipItemId) -> Option<&ClipSummary> {
        self.id_to_slot
            .get(&id)
            .map(|&slot| &self.candidates[slot].summary)
    }

    pub fn get_candidate(&self, id: ClipItemId) -> Option<&SearchCandidate> {
        self.id_to_slot.get(&id).map(|&slot| &self.candidates[slot])
    }

    /// Updates the favorite (`is_pinned`) state of a resident item in place.
    pub fn update_favorite(&mut self, id: ClipItemId, pinned: bool) -> bool {
        let Some(&slot) = self.id_to_slot.get(&id) else {
            return false;
        };
        self.is_pinned[slot] = pinned;
        self.candidates[slot].summary.is_pinned = pinned;
        if !pinned {
            self.evict_to_soft_cap();
        }
        true
    }

    /// Updates the custom group assignment of a resident item in place.
    pub fn update_group(&mut self, id: ClipItemId, group_id: Option<GroupId>) -> bool {
        let Some(&slot) = self.id_to_slot.get(&id) else {
            return false;
        };
        self.group_ids[slot] = group_id;
        self.candidates[slot].summary.group_id = group_id;
        if group_id.is_none() {
            self.evict_to_soft_cap();
        }
        true
    }

    /// Clears `deleted_group_id` from all resident entries after a group deletion.
    pub fn clear_deleted_group(&mut self, deleted_group_id: GroupId) {
        let mut cleared_any = false;
        for slot in 0..self.group_ids.len() {
            if self.group_ids[slot] == Some(deleted_group_id) {
                self.group_ids[slot] = None;
                self.candidates[slot].summary.group_id = None;
                cleared_any = true;
            }
        }
        if cleared_any {
            self.evict_to_soft_cap();
        }
    }

    /// Updates the searchable alias of a resident item in place.
    pub fn update_alias(&mut self, id: ClipItemId, alias: &str) -> bool {
        let Some(&slot) = self.id_to_slot.get(&id) else {
            return false;
        };
        self.candidates[slot].summary.alias = alias.trim().to_owned();
        true
    }

    /// Updates the recognized OCR text of a resident item in place.
    pub fn update_ocr_text(&mut self, id: ClipItemId, ocr_text: &str) -> bool {
        let Some(&slot) = self.id_to_slot.get(&id) else {
            return false;
        };
        self.candidates[slot].summary.ocr_text = ocr_text.trim().to_owned();
        true
    }

    /// Synchronizes all `pin_order` slots (`1..=N`) with the authoritative ordered list of
    /// top-pinned IDs from storage, returning any pinned IDs not yet resident in [`HotIndex`].
    pub fn sync_pin_orders(&mut self, ordered_pinned_ids: &[ClipItemId]) -> Vec<ClipItemId> {
        for slot in 0..self.pin_orders.len() {
            self.pin_orders[slot] = None;
            self.candidates[slot].summary.pin_order = None;
        }

        let mut missing = Vec::new();
        for (idx, &pid) in ordered_pinned_ids.iter().enumerate() {
            let order = (idx + 1) as i64;
            if let Some(&slot) = self.id_to_slot.get(&pid) {
                self.pin_orders[slot] = Some(order);
                self.candidates[slot].summary.pin_order = Some(order);
            } else {
                missing.push(pid);
            }
        }

        self.evict_to_soft_cap();
        missing
    }

    /// Releases spare heap capacity across all SoA vectors and lookup maps during idle standby.
    pub fn shrink_to_fit(&mut self) {
        self.ids.shrink_to_fit();
        self.kinds.shrink_to_fit();
        self.subtypes.shrink_to_fit();
        self.is_pinned.shrink_to_fit();
        self.pin_orders.shrink_to_fit();
        self.group_ids.shrink_to_fit();
        self.updated_at_ms.shrink_to_fit();
        self.candidates.shrink_to_fit();
        self.id_to_slot.shrink_to_fit();
    }

    /// Executes an in-memory filtered and ranked query over SoA columns.
    ///
    /// When no keyword, regex, or application filter is active, matches are sorted directly via
    /// SoA metadata columns without lowercase string allocations.
    pub fn query(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        query: &str,
        hide_favorites_in_all: bool,
        ctx: SearchContext<'_>,
        limit: usize,
    ) -> Vec<ClipSummary> {
        if limit == 0 || tab == FilterTab::Accounts {
            return Vec::new();
        }

        let parsed = parse_query(query);
        let effective_tab = if tab == FilterTab::All {
            parsed.type_filter.unwrap_or(FilterTab::All)
        } else {
            tab
        };
        if effective_tab == FilterTab::Accounts {
            return Vec::new();
        }

        let exclude_favorites = hide_favorites_in_all
            && effective_tab == FilterTab::All
            && group_id.is_none()
            && !parsed.has_filters();

        let has_text_or_regex_or_app = !parsed.free_text.is_empty()
            || parsed.regex_pattern.is_some()
            || parsed.app_filter.is_some();

        if !has_text_or_regex_or_app {
            let mut matched_slots = Vec::new();
            for slot in 0..self.ids.len() {
                if exclude_favorites && self.is_pinned[slot] {
                    continue;
                }
                if let Some(gid) = group_id
                    && self.group_ids[slot] != Some(gid)
                {
                    continue;
                }
                if !columns_match_filter_tab(
                    self.kinds[slot],
                    self.subtypes[slot],
                    self.is_pinned[slot],
                    effective_tab,
                ) {
                    continue;
                }
                matched_slots.push(slot);
            }

            matched_slots.sort_by_key(|&slot| {
                (
                    self.pin_orders[slot].is_none(),
                    self.pin_orders[slot],
                    Reverse(self.updated_at_ms[slot]),
                    Reverse(self.ids[slot].0),
                )
            });

            return matched_slots
                .into_iter()
                .take(limit)
                .map(|slot| {
                    let mut summary = self.candidates[slot].summary.clone();
                    summary.match_snippet = None;
                    summary
                })
                .collect();
        }

        let mut matched_candidates = Vec::new();
        let mut max_cand_ts = ctx.now_ms;
        for slot in 0..self.ids.len() {
            if exclude_favorites && self.is_pinned[slot] {
                continue;
            }
            if let Some(gid) = group_id
                && self.group_ids[slot] != Some(gid)
            {
                continue;
            }
            if !columns_match_filter_tab(
                self.kinds[slot],
                self.subtypes[slot],
                self.is_pinned[slot],
                effective_tab,
            ) {
                continue;
            }
            if let Some(type_tab) = parsed.type_filter
                && type_tab != effective_tab
                && !columns_match_filter_tab(
                    self.kinds[slot],
                    self.subtypes[slot],
                    self.is_pinned[slot],
                    type_tab,
                )
            {
                continue;
            }
            let cand = &self.candidates[slot];
            let cand_ts = cand
                .last_pasted_at_ms
                .unwrap_or(cand.summary.updated_at_ms)
                .max(cand.summary.updated_at_ms);
            if cand_ts > max_cand_ts {
                max_cand_ts = cand_ts;
            }
            matched_candidates.push(cand.clone());
        }

        let sys_now_ms = if ctx.now_ms > 0 {
            ctx.now_ms
        } else {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
        };
        let effective_ctx = SearchContext {
            active_app: ctx.active_app,
            now_ms: sys_now_ms.max(max_cand_ts),
        };

        filter_and_rank_candidates_with_context(matched_candidates, &parsed, effective_ctx)
            .into_iter()
            .take(limit)
            .collect()
    }

    /// Verifies structural SoA invariants, `id_to_slot` bijection, and soft-cap eviction rules.
    pub fn validate_invariants(&self) -> Result<(), String> {
        let n = self.ids.len();
        if self.kinds.len() != n
            || self.subtypes.len() != n
            || self.is_pinned.len() != n
            || self.pin_orders.len() != n
            || self.group_ids.len() != n
            || self.updated_at_ms.len() != n
            || self.candidates.len() != n
            || self.id_to_slot.len() != n
        {
            return Err(format!(
                "SoA column length mismatch: ids={n}, kinds={}, subtypes={}, is_pinned={}, pin_orders={}, group_ids={}, updated_at_ms={}, candidates={}, map={}",
                self.kinds.len(),
                self.subtypes.len(),
                self.is_pinned.len(),
                self.pin_orders.len(),
                self.group_ids.len(),
                self.updated_at_ms.len(),
                self.candidates.len(),
                self.id_to_slot.len(),
            ));
        }

        for slot in 0..n {
            let id = self.ids[slot];
            if self.id_to_slot.get(&id) != Some(&slot) {
                return Err(format!(
                    "id_to_slot mismatch for {id:?}: expected Some({slot}), got {:?}",
                    self.id_to_slot.get(&id)
                ));
            }
            let sum = &self.candidates[slot].summary;
            if sum.id != id
                || sum.kind != self.kinds[slot]
                || sum.subtype != self.subtypes[slot]
                || sum.is_pinned != self.is_pinned[slot]
                || sum.pin_order != self.pin_orders[slot]
                || sum.group_id != self.group_ids[slot]
                || sum.updated_at_ms != self.updated_at_ms[slot]
            {
                return Err(format!(
                    "SoA column value out of sync with candidate summary at slot {slot} ({id:?})"
                ));
            }
        }

        if n > self.soft_cap {
            for slot in 0..n {
                if self.is_slot_evictable(slot) {
                    return Err(format!(
                        "len ({n}) exceeds soft_cap ({}) while evictable slot {slot} ({:?}) remains",
                        self.soft_cap, self.ids[slot]
                    ));
                }
            }
        }

        Ok(())
    }

    fn push_or_replace_without_evict(&mut self, mut candidate: SearchCandidate) {
        candidate.summary.match_snippet = None;
        let id = candidate.summary.id;
        if let Some(&slot) = self.id_to_slot.get(&id) {
            self.kinds[slot] = candidate.summary.kind;
            self.subtypes[slot] = candidate.summary.subtype;
            self.is_pinned[slot] = candidate.summary.is_pinned;
            self.pin_orders[slot] = candidate.summary.pin_order;
            self.group_ids[slot] = candidate.summary.group_id;
            self.updated_at_ms[slot] = candidate.summary.updated_at_ms;
            self.candidates[slot] = candidate;
            return;
        }

        let slot = self.ids.len();
        self.ids.push(id);
        self.kinds.push(candidate.summary.kind);
        self.subtypes.push(candidate.summary.subtype);
        self.is_pinned.push(candidate.summary.is_pinned);
        self.pin_orders.push(candidate.summary.pin_order);
        self.group_ids.push(candidate.summary.group_id);
        self.updated_at_ms.push(candidate.summary.updated_at_ms);
        self.candidates.push(candidate);
        self.id_to_slot.insert(id, slot);
    }

    fn is_slot_evictable(&self, slot: usize) -> bool {
        self.pin_orders[slot].is_none() && !self.is_pinned[slot] && self.group_ids[slot].is_none()
    }

    fn evict_to_soft_cap(&mut self) {
        while self.ids.len() > self.soft_cap {
            let mut victim_slot: Option<usize> = None;
            let mut victim_key: Option<(i64, i64)> = None;

            for slot in 0..self.ids.len() {
                if !self.is_slot_evictable(slot) {
                    continue;
                }
                let key = (self.updated_at_ms[slot], self.ids[slot].0);
                if victim_key.is_none_or(|best| key < best) {
                    victim_key = Some(key);
                    victim_slot = Some(slot);
                }
            }

            let Some(slot) = victim_slot else {
                break;
            };
            self.swap_remove_slot(slot);
        }
    }

    fn swap_remove_slot(&mut self, slot: usize) {
        let removed_id = self.ids.swap_remove(slot);
        let _ = self.kinds.swap_remove(slot);
        let _ = self.subtypes.swap_remove(slot);
        let _ = self.is_pinned.swap_remove(slot);
        let _ = self.pin_orders.swap_remove(slot);
        let _ = self.group_ids.swap_remove(slot);
        let _ = self.updated_at_ms.swap_remove(slot);
        let _ = self.candidates.swap_remove(slot);
        self.id_to_slot.remove(&removed_id);

        if slot < self.ids.len() {
            let moved_id = self.ids[slot];
            self.id_to_slot.insert(moved_id, slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn make_candidate(id: i64, text: &str, ts: i64) -> SearchCandidate {
        SearchCandidate {
            summary: ClipSummary {
                id: ClipItemId(id),
                content_hash: format!("hash_{id}"),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: text.to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                thumb_ref: None,
                source_app_name: Some("Editor".to_owned()),
                is_pinned: false,
                pin_order: None,
                group_id: None,
                use_count: 1,
                byte_size: text.len() as u64,
                meta_json: "{}".to_owned(),
                created_at_ms: ts,
                updated_at_ms: ts,
                match_snippet: None,
            },
            search_text: text.to_owned(),
            pinyin_index: String::new(),
            paste_count: 0,
            last_pasted_at_ms: None,
            paste_apps_json: "{}".to_owned(),
        }
    }

    #[test]
    fn evicts_oldest_ordinary_entries_while_preserving_pinned_favorited_and_grouped() -> TestResult
    {
        let mut hot = HotIndex::new(3);

        let mut fav = make_candidate(1, "fav", 10);
        fav.summary.is_pinned = true;

        let mut top_pin = make_candidate(2, "top-pin", 20);
        top_pin.summary.pin_order = Some(1);

        let mut grouped = make_candidate(3, "grouped", 30);
        grouped.summary.group_id = Some(GroupId(1));

        let old_plain = make_candidate(4, "old-plain", 40);
        let new_plain = make_candidate(5, "new-plain", 50);

        for c in [fav, top_pin, grouped, old_plain, new_plain] {
            hot.upsert(c);
        }
        hot.set_total_db_count(5);

        // Even with soft_cap = 3, all 3 protected entries remain while both ordinary entries
        // exceeding soft_cap are evicted cleanly.
        assert_eq!(hot.len(), 3);
        assert!(hot.contains(ClipItemId(1)));
        assert!(hot.contains(ClipItemId(2)));
        assert!(hot.contains(ClipItemId(3)));
        assert!(!hot.contains(ClipItemId(4)));
        assert!(!hot.contains(ClipItemId(5)));
        assert!(!hot.is_complete_mirror());
        hot.validate_invariants()?;

        // Unfavoriting item 1 leaves 2 protected items, allowing a new ordinary item up to soft_cap=3.
        assert!(hot.update_favorite(ClipItemId(1), false));
        hot.upsert(make_candidate(6, "fresh-plain", 60));
        assert_eq!(hot.len(), 3);
        assert!(!hot.contains(ClipItemId(1)));
        assert!(hot.contains(ClipItemId(6)));
        hot.validate_invariants()?;

        Ok(())
    }

    #[test]
    fn fast_soa_query_orders_top_pinned_first_and_respects_favorite_hiding() -> TestResult {
        let mut c1 = make_candidate(1, "older plain", 100);
        c1.summary.subtype = SmartSubtype::Code;
        let mut c2 = make_candidate(2, "favorite code", 200);
        c2.summary.is_pinned = true;
        c2.summary.subtype = SmartSubtype::Code;
        let c3 = make_candidate(3, "newest plain", 300);
        let mut c4 = make_candidate(4, "pinned top", 50);
        c4.summary.pin_order = Some(1);

        let hot = HotIndex::from_candidates(vec![c1, c2, c3, c4], 4, 10);
        assert!(hot.is_complete_mirror());
        hot.validate_invariants()?;

        let all_hidden = hot.query(FilterTab::All, None, "", true, SearchContext::default(), 10);
        let ids: Vec<i64> = all_hidden.iter().map(|s| s.id.0).collect();
        assert_eq!(ids, vec![4, 3, 1]);

        let code_all = hot.query(
            FilterTab::Code,
            None,
            "",
            true,
            SearchContext::default(),
            10,
        );
        let code_ids: Vec<i64> = code_all.iter().map(|s| s.id.0).collect();
        assert_eq!(code_ids, vec![2, 1]);

        let searched = hot.query(
            FilterTab::All,
            None,
            "favorite",
            true,
            SearchContext::default(),
            10,
        );
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].id, ClipItemId(2));

        Ok(())
    }
}
