//! Columnar Structure-of-Arrays (SoA) hot in-memory index.
//!
//! Keeps up to `5,000` compact metadata entries resident in RAM (~500 KiB–1 MiB) and reuses a
//! single `nucleo_matcher::Matcher` across keystrokes for sub-millisecond pure-memory search
//! and `O(1)` group counting.

use std::collections::BTreeMap;
use std::sync::Arc;

use cbx_model::{ClipItemId, ClipKind, ClipRowMeta, FilterTab, GroupId, SmartSubtype};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Maximum hot entries held in RAM; older entries stay safely in SQLCipher `history.db`.
pub const MAX_HOT_INDEX_ITEMS: usize = 5_000;

/// Active filter + query specification submitted to [`HotIndex::query`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QuerySpec {
    pub tab: FilterTab,
    pub group_id: Option<GroupId>,
    pub text: String,
    pub hide_favorites_in_all: bool,
}

/// Pure-memory search outcome containing matched rows and `O(1)` group counts.
#[derive(Debug, Clone)]
pub struct SearchOutcome {
    pub rows: Arc<[ClipRowMeta]>,
    pub total_matched: usize,
    pub group_counts: BTreeMap<GroupId, usize>,
}

/// Columnar SoA in-memory hot index with reusable fuzzy matcher (zero per-keystroke 10MB alloc).
pub struct HotIndex {
    metas: Vec<ClipRowMeta>,
    /// Compact lowercase search haystack (title + alias + source + pinyin, <= 256 bytes each).
    haystacks: Vec<Box<str>>,
    group_counts: BTreeMap<GroupId, usize>,
    matcher: Matcher,
    utf32_scratch: Vec<char>,
}

impl Default for HotIndex {
    fn default() -> Self {
        Self::new()
    }
}

impl HotIndex {
    pub fn new() -> Self {
        Self {
            metas: Vec::new(),
            haystacks: Vec::new(),
            group_counts: BTreeMap::new(),
            matcher: Matcher::new(Config::DEFAULT),
            utf32_scratch: Vec::with_capacity(256),
        }
    }

    pub fn len(&self) -> usize {
        self.metas.len()
    }

    pub fn is_empty(&self) -> bool {
        self.metas.is_empty()
    }

    /// Estimates resident heap footprint of the columnar index in bytes.
    pub fn estimated_memory_bytes(&self) -> usize {
        let meta_fixed = self.metas.len() * std::mem::size_of::<ClipRowMeta>();
        let meta_strs: usize = self
            .metas
            .iter()
            .map(|m| {
                m.title.len()
                    + m.subtitle.len()
                    + m.alias.as_ref().map_or(0, |s| s.len())
                    + m.masked_title.as_ref().map_or(0, |s| s.len())
            })
            .sum();
        let hay_bytes: usize = self.haystacks.iter().map(|h| h.len()).sum();
        meta_fixed + meta_strs + hay_bytes
    }

    /// Hydrates or replaces the entire hot index in descending recency order.
    pub fn hydrate(&mut self, rows: Vec<(ClipRowMeta, String)>) {
        self.metas.clear();
        self.haystacks.clear();
        self.group_counts.clear();
        for (meta, hay) in rows.into_iter().take(MAX_HOT_INDEX_ITEMS) {
            if let Some(gid) = meta.group_id {
                *self.group_counts.entry(gid).or_insert(0) += 1;
            }
            self.metas.push(meta);
            self.haystacks.push(hay.into_boxed_str());
        }
    }

    /// Inserts or updates an entry while preserving top-pinned ordering (`pin_order ASC` before
    /// unpinned items) and never evicting favorites, pinned, or sensitive clips on capacity overflow.
    pub fn upsert_front(&mut self, meta: ClipRowMeta, haystack: String) {
        self.remove_by_id(meta.id);
        if let Some(gid) = meta.group_id {
            *self.group_counts.entry(gid).or_insert(0) += 1;
        }
        let insert_idx = match meta.pin_order {
            Some(order) => self
                .metas
                .iter()
                .position(|m| m.pin_order.is_none_or(|o| o > order))
                .unwrap_or(self.metas.len()),
            None => self
                .metas
                .iter()
                .position(|m| m.pin_order.is_none())
                .unwrap_or(self.metas.len()),
        };
        self.metas.insert(insert_idx, meta);
        self.haystacks.insert(insert_idx, haystack.into_boxed_str());
        if self.metas.len() > MAX_HOT_INDEX_ITEMS {
            let evict_idx = self
                .metas
                .iter()
                .rposition(|m| !m.is_protected_from_quick_clear())
                .unwrap_or(self.metas.len() - 1);
            let evicted = self.metas.remove(evict_idx);
            let _ = self.haystacks.remove(evict_idx);
            if let Some(gid) = evicted.group_id
                && let Some(cnt) = self.group_counts.get_mut(&gid)
            {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    self.group_counts.remove(&gid);
                }
            }
        }
    }

    /// Removes a single entry by ID while keeping `group_counts` and parallel arrays in sync.
    pub fn remove_by_id(&mut self, id: ClipItemId) -> bool {
        let Some(pos) = self.metas.iter().position(|m| m.id == id) else {
            return false;
        };
        let old = self.metas.remove(pos);
        let _ = self.haystacks.remove(pos);
        if let Some(gid) = old.group_id
            && let Some(cnt) = self.group_counts.get_mut(&gid)
        {
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                self.group_counts.remove(&gid);
            }
        }
        true
    }

    /// Applies "Clear History (Keep Favorites & Accounts)" directly on the in-memory hot index.
    pub fn retain_favorites_and_accounts(&mut self) -> usize {
        let before = self.metas.len();
        let mut next_metas = Vec::with_capacity(before);
        let mut next_hays = Vec::with_capacity(before);
        self.group_counts.clear();

        for (meta, hay) in self.metas.drain(..).zip(self.haystacks.drain(..)) {
            if meta.is_protected_from_quick_clear() {
                if let Some(gid) = meta.group_id {
                    *self.group_counts.entry(gid).or_insert(0) += 1;
                }
                next_metas.push(meta);
                next_hays.push(hay);
            }
        }
        self.metas = next_metas;
        self.haystacks = next_hays;
        before.saturating_sub(self.metas.len())
    }

    pub fn group_counts(&self) -> &BTreeMap<GroupId, usize> {
        &self.group_counts
    }

    /// Executes pure-memory filtering + fuzzy ranking using the pre-allocated `Matcher`.
    pub fn query(&mut self, spec: &QuerySpec) -> SearchOutcome {
        let needle = spec.text.trim();
        let pattern = if needle.is_empty() {
            None
        } else {
            Some(Pattern::parse(
                needle,
                CaseMatching::Ignore,
                Normalization::Smart,
            ))
        };

        let mut scored: Vec<(u32, usize)> = Vec::with_capacity(128);
        for (idx, meta) in self.metas.iter().enumerate() {
            if !matches_tab_and_group(meta, spec) {
                continue;
            }
            if let Some(pat) = &pattern {
                self.utf32_scratch.clear();
                let hay = Utf32Str::new(&self.haystacks[idx], &mut self.utf32_scratch);
                if let Some(score) = pat.score(hay, &mut self.matcher) {
                    scored.push((score, idx));
                }
            } else {
                scored.push((0, idx));
            }
        }

        if pattern.is_some() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        }
        let total_matched = scored.len();
        let rows: Vec<ClipRowMeta> = scored
            .into_iter()
            .map(|(_, idx)| self.metas[idx].clone())
            .collect();

        SearchOutcome {
            rows: rows.into(),
            total_matched,
            group_counts: self.group_counts.clone(),
        }
    }

    pub fn contains_id(&self, id: ClipItemId) -> bool {
        self.metas.iter().any(|m| m.id == id)
    }
}

fn matches_tab_and_group(meta: &ClipRowMeta, spec: &QuerySpec) -> bool {
    if let Some(gid) = spec.group_id
        && meta.group_id != Some(gid)
    {
        return false;
    }
    match spec.tab {
        FilterTab::All => !(spec.hide_favorites_in_all && meta.is_favorite),
        FilterTab::Favorites => meta.is_favorite,
        FilterTab::Accounts => meta.is_sensitive,
        FilterTab::Text => matches!(meta.kind, ClipKind::Text | ClipKind::RichText),
        FilterTab::Image => meta.kind == ClipKind::Image,
        FilterTab::Code => matches!(meta.subtype, SmartSubtype::Code | SmartSubtype::Json),
        FilterTab::Color => meta.subtype == SmartSubtype::Color,
        FilterTab::Files => meta.kind == ClipKind::Files,
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    fn make_row(i: i64, fav: bool, sens: bool) -> (ClipRowMeta, String) {
        let title = format!("Snippet item #{i} rust gpui clipboard");
        let meta = ClipRowMeta {
            id: ClipItemId(i),
            kind: ClipKind::Text,
            subtype: if i % 5 == 0 {
                SmartSubtype::Code
            } else {
                SmartSubtype::Plain
            },
            detected_lang: None,
            title: Arc::from(title.as_str()),
            subtitle: Arc::from("Code"),
            masked_title: None,
            alias: None,
            group_id: (i % 10 == 0).then_some(GroupId(1)),
            pin_order: None,
            is_favorite: fav,
            has_ocr: false,
            is_sensitive: sens,
            is_otp: false,
            byte_size: title.len() as u64,
            thumb_hash: None,
            match_snippet: None,
            created_at_ms: 1_700_000_000_000 + i,
            updated_at_ms: 1_700_000_000_000 + i,
        };
        (meta, title.to_ascii_lowercase())
    }

    #[test]
    fn hot_index_5000_rows_stays_compact_and_searches_fast() {
        let mut idx = HotIndex::new();
        let rows: Vec<_> = (1..=5_000).map(|i| make_row(i, i == 1, i == 2)).collect();
        idx.hydrate(rows);
        assert_eq!(idx.len(), 5_000);

        let mem = idx.estimated_memory_bytes();
        assert!(
            mem <= 2 * 1024 * 1024,
            "5,000-row HotIndex exceeded 2 MiB budget: {mem} bytes"
        );
        assert_eq!(idx.group_counts().get(&GroupId(1)), Some(&500));

        let spec = QuerySpec {
            tab: FilterTab::Code,
            group_id: None,
            text: "gpui 4990".to_owned(),
            hide_favorites_in_all: false,
        };
        let start = Instant::now();
        let res = idx.query(&spec);
        let elapsed = start.elapsed();
        assert!(res.total_matched >= 1);
        assert!(
            elapsed < Duration::from_millis(25),
            "5,000-row search took {elapsed:?} in debug build"
        );

        let removed = idx.retain_favorites_and_accounts();
        assert_eq!(removed, 4_998);
        assert_eq!(idx.len(), 2);
        assert!(idx.contains_id(ClipItemId(1)));
        assert!(idx.contains_id(ClipItemId(2)));
    }
}
