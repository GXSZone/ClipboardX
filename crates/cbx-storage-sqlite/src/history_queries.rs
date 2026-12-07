//! Read-side projections, hot-index hydration, FTS5 + Unicode `LIKE` search queries,
//! cold payload loading, and archive export queries for [`HistoryStore`].

use cbx_model::{
    ClipItem, ClipItemId, ClipKind, ClipSummary, FilterTab, GroupId, SmartSubtype, StorageError,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::history_repo::HistoryStore;

/// Candidate row returned for full-text, pinyin, regex, frecency, and fuzzy search ranking.
#[derive(Debug, Clone)]
pub struct SearchCandidate {
    pub summary: ClipSummary,
    pub search_text: String,
    pub pinyin_index: String,
    pub paste_count: u32,
    pub last_pasted_at_ms: Option<i64>,
    pub paste_apps_json: String,
}

impl HistoryStore {
    /// Efficiently loads up to `limit` hot-index candidates ordered by independent top-pin order
    /// first and then `updated_at DESC`, omitting cold `payload_inline` columns for fast startup
    /// hydration.
    pub fn load_hot_candidates(&self, limit: usize) -> Result<Vec<SearchCandidate>, StorageError> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT c.id, c.content_hash, c.kind, c.detected_subtype, c.detected_lang,
                        c.preview_text, c.alias, c.ocr_text, c.thumb_ref, c.source_app_name,
                        c.is_pinned, c.group_id, c.use_count, c.byte_size, c.meta_json,
                        c.created_at, c.updated_at, c.pin_order,
                        c.search_text, c.pinyin_index,
                        c.paste_count, c.last_pasted_at, c.paste_apps_json
                 FROM clip_items c
                 ORDER BY (c.pin_order IS NULL) ASC, c.pin_order ASC, c.updated_at DESC
                 LIMIT ?1",
            )
            .map_err(|err| {
                StorageError::Database(format!("prepare load_hot_candidates failed: {err}"))
            })?;

        let rows = stmt
            .query_map(params![limit as i64], map_search_candidate_row)
            .map_err(|err| {
                StorageError::Database(format!("execute load_hot_candidates failed: {err}"))
            })?;

        let mut out = Vec::with_capacity(limit.min(512));
        for row in rows {
            out.push(row.map_err(|err| StorageError::Database(err.to_string()))?);
        }
        Ok(out)
    }

    /// Queries lightweight list summaries filtered by tab, optional group, and optional query.
    pub fn query_summaries(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ClipSummary>, StorageError> {
        let trimmed = query.trim();
        let exclude_favorites = tab == FilterTab::All && group_id.is_none() && trimmed.is_empty();
        if trimmed.is_empty() {
            return self.query_summary_rows_only(tab, group_id, exclude_favorites, limit);
        }
        let candidates =
            self.query_search_candidates(tab, group_id, trimmed, exclude_favorites, limit)?;
        Ok(candidates.into_iter().map(|c| c.summary).collect())
    }

    /// Lightweight summary-only query path for empty searches that omits `search_text`,
    /// `pinyin_index`, and `paste_apps_json` columns to avoid decrypting/allocating large
    /// full-text payloads when rendering the main list.
    pub fn query_summary_rows_only(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        exclude_favorites: bool,
        limit: usize,
    ) -> Result<Vec<ClipSummary>, StorageError> {
        if tab == FilterTab::Accounts || limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.lock_conn()?;
        let mut clauses = Vec::new();
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
        append_base_filter_clauses(
            tab,
            group_id,
            exclude_favorites,
            &mut clauses,
            &mut bind_vals,
        );

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        bind_vals.push(rusqlite::types::Value::Integer(limit as i64));
        let limit_idx = bind_vals.len();

        let sql = format!(
            "SELECT c.id, c.content_hash, c.kind, c.detected_subtype, c.detected_lang,
                    c.preview_text, c.alias, c.ocr_text, c.thumb_ref, c.source_app_name,
                    c.is_pinned, c.group_id, c.use_count, c.byte_size, c.meta_json,
                    c.created_at, c.updated_at, c.pin_order
             FROM clip_items c
             {where_sql}
             ORDER BY (c.pin_order IS NULL) ASC, c.pin_order ASC, c.updated_at DESC
             LIMIT ?{limit_idx}"
        );

        let mut stmt = conn.prepare(&sql).map_err(|err| {
            StorageError::Database(format!("prepare summary_rows_only failed: {err}"))
        })?;
        let rows = stmt
            .query_map(rusqlite::params_from_iter(bind_vals), map_summary_row)
            .map_err(|err| {
                StorageError::Database(format!("execute summary_rows_only failed: {err}"))
            })?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| StorageError::Database(err.to_string()))?);
        }
        Ok(out)
    }

    /// Queries full search candidates (including full `search_text` and `pinyin_index`) using
    /// FTS5 prefix matching + escaped multi-token `LIKE` recall, with automatic recent-item
    /// fallback for short subsequence fuzzy queries.
    pub fn query_search_candidates(
        &self,
        tab: FilterTab,
        group_id: Option<GroupId>,
        query: &str,
        exclude_favorites: bool,
        limit: usize,
    ) -> Result<Vec<SearchCandidate>, StorageError> {
        if tab == FilterTab::Accounts || limit == 0 {
            return Ok(Vec::new());
        }

        let conn = self.lock_conn()?;
        let trimmed = query.trim();
        let primary =
            self.run_candidate_query(&conn, tab, group_id, trimmed, exclude_favorites, limit)?;
        if !primary.is_empty() || trimmed.is_empty() || trimmed.chars().count() > 24 {
            return Ok(primary);
        }

        // Subsequence fuzzy fallback when exact/FTS/LIKE recall yields zero rows on a short query.
        let fallback_limit = (limit.saturating_mul(3)).clamp(80, 240);
        self.run_candidate_query(&conn, tab, group_id, "", exclude_favorites, fallback_limit)
    }

    fn run_candidate_query(
        &self,
        conn: &Connection,
        tab: FilterTab,
        group_id: Option<GroupId>,
        trimmed_query: &str,
        exclude_favorites: bool,
        limit: usize,
    ) -> Result<Vec<SearchCandidate>, StorageError> {
        let mut clauses = Vec::new();
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
        append_base_filter_clauses(
            tab,
            group_id,
            exclude_favorites,
            &mut clauses,
            &mut bind_vals,
        );

        let mut unicode_tokens_lower: Vec<String> = Vec::new();
        if !trimmed_query.is_empty() {
            let tokens: Vec<&str> = trimmed_query
                .split_whitespace()
                .filter(|t| !t.is_empty())
                .take(8)
                .collect();

            let has_unicode_case_folding = tokens.iter().any(|t| has_non_ascii_cased_char(t));
            if has_unicode_case_folding {
                // SQLite `LIKE` is ASCII-only case-insensitive: keep SQL pre-filtering for tokens
                // without non-ASCII cased letters, and filter non-ASCII cased tokens in Rust using
                // full Unicode `.to_lowercase()` so queries like `Ä`/`É`/`Привет` never miss rows.
                let mut ascii_like_clauses = Vec::new();
                for tok in &tokens {
                    if has_non_ascii_cased_char(tok) {
                        unicode_tokens_lower.push(tok.to_lowercase());
                    } else {
                        let escaped = escape_like_token(tok);
                        let like_pattern = format!("%{escaped}%");
                        bind_vals.push(rusqlite::types::Value::Text(like_pattern));
                        let idx = bind_vals.len();
                        ascii_like_clauses.push(format!(
                            "(c.search_text LIKE ?{idx} ESCAPE '\\' OR c.alias LIKE ?{idx} ESCAPE '\\' OR c.pinyin_index LIKE ?{idx} ESCAPE '\\' OR c.ocr_text LIKE ?{idx} ESCAPE '\\' OR COALESCE(c.source_app_name, '') LIKE ?{idx} ESCAPE '\\')"
                        ));
                    }
                }
                if !ascii_like_clauses.is_empty() {
                    clauses.push(format!("({})", ascii_like_clauses.join(" AND ")));
                }
            } else {
                let mut token_like_clauses = Vec::with_capacity(tokens.len());
                for tok in &tokens {
                    let escaped = escape_like_token(tok);
                    let like_pattern = format!("%{escaped}%");
                    bind_vals.push(rusqlite::types::Value::Text(like_pattern));
                    let idx = bind_vals.len();
                    token_like_clauses.push(format!(
                        "(c.search_text LIKE ?{idx} ESCAPE '\\' OR c.alias LIKE ?{idx} ESCAPE '\\' OR c.pinyin_index LIKE ?{idx} ESCAPE '\\' OR c.ocr_text LIKE ?{idx} ESCAPE '\\' OR COALESCE(c.source_app_name, '') LIKE ?{idx} ESCAPE '\\')"
                    ));
                }
                let combined_like = token_like_clauses.join(" AND ");

                if let Some(fts_expr) = build_fts5_match_expr(&tokens) {
                    bind_vals.push(rusqlite::types::Value::Text(fts_expr));
                    let fts_idx = bind_vals.len();
                    clauses.push(format!(
                        "(c.id IN (SELECT rowid FROM clip_items_fts WHERE clip_items_fts MATCH ?{fts_idx}) OR ({combined_like}))"
                    ));
                } else if !combined_like.is_empty() {
                    clauses.push(format!("({combined_like})"));
                }
            }
        }

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let limit_sql = if unicode_tokens_lower.is_empty() {
            bind_vals.push(rusqlite::types::Value::Integer(limit as i64));
            format!("LIMIT ?{}", bind_vals.len())
        } else {
            String::new()
        };

        let sql = format!(
            "SELECT c.id, c.content_hash, c.kind, c.detected_subtype, c.detected_lang,
                    c.preview_text, c.alias, c.ocr_text, c.thumb_ref, c.source_app_name,
                    c.is_pinned, c.group_id, c.use_count, c.byte_size, c.meta_json,
                    c.created_at, c.updated_at, c.pin_order,
                    c.search_text, c.pinyin_index,
                    c.paste_count, c.last_pasted_at, c.paste_apps_json
             FROM clip_items c
             {where_sql}
             ORDER BY (c.pin_order IS NULL) ASC, c.pin_order ASC, c.updated_at DESC
             {limit_sql}"
        );

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|err| StorageError::Database(format!("prepare query failed: {err}")))?;

        let rows = stmt
            .query_map(
                rusqlite::params_from_iter(bind_vals),
                map_search_candidate_row,
            )
            .map_err(|err| StorageError::Database(format!("execute query failed: {err}")))?;

        let mut out = Vec::new();
        for row in rows {
            let cand = row.map_err(|err| StorageError::Database(err.to_string()))?;
            if unicode_tokens_lower.is_empty()
                || candidate_matches_unicode_tokens(&cand, &unicode_tokens_lower)
            {
                out.push(cand);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Loads total stored history item count for the filter strip counter.
    pub fn total_count(&self) -> Result<u64, StorageError> {
        let conn = self.lock_conn()?;
        let count: i64 = conn
            .query_row("SELECT count(*) FROM clip_items", [], |r| r.get(0))
            .map_err(|err| StorageError::Database(format!("count query failed: {err}")))?;
        Ok(count.max(0) as u64)
    }

    /// Loads a full item by ID, reading encrypted inline/blob metadata on demand.
    pub fn get_item(&self, id: ClipItemId) -> Result<ClipItem, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, content_hash, kind, detected_subtype, detected_lang,
                        preview_text, alias, ocr_text, thumb_ref, source_app_name,
                        is_pinned, group_id, use_count, byte_size, meta_json,
                        created_at, updated_at, pin_order,
                        search_text, payload_inline, blob_ref
                 FROM clip_items
                 WHERE id = ?1",
            )
            .map_err(|err| StorageError::Database(format!("prepare get_item failed: {err}")))?;

        let item = stmt
            .query_row(params![id.0], map_clip_item_row)
            .optional()
            .map_err(|err| StorageError::Database(format!("get_item failed: {err}")))?;

        item.ok_or_else(|| StorageError::NotFound(id.to_string()))
    }

    /// Returns distinct encrypted thumbnail blob hashes currently referenced in `clip_items`.
    pub fn distinct_thumb_refs(&self) -> Result<Vec<String>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare("SELECT DISTINCT thumb_ref FROM clip_items WHERE thumb_ref IS NOT NULL")
            .map_err(|err| StorageError::Database(format!("distinct_thumb_refs prepare: {err}")))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|err| StorageError::Database(format!("distinct_thumb_refs query: {err}")))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| StorageError::Database(err.to_string()))?);
        }
        Ok(out)
    }

    /// Exports all stored history items with complete inline payloads and blob references.
    pub fn export_all_items(&self) -> Result<Vec<ClipItem>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT id, content_hash, kind, detected_subtype, detected_lang,
                        preview_text, alias, ocr_text, thumb_ref, source_app_name,
                        is_pinned, group_id, use_count, byte_size, meta_json,
                        created_at, updated_at, pin_order,
                        search_text, payload_inline, blob_ref
                 FROM clip_items
                 ORDER BY (pin_order IS NULL) ASC, pin_order ASC, updated_at ASC",
            )
            .map_err(|err| StorageError::Database(format!("export prepare failed: {err}")))?;

        let rows = stmt
            .query_map([], map_clip_item_row)
            .map_err(|err| StorageError::Database(format!("export query failed: {err}")))?;

        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|err| StorageError::Database(err.to_string()))?);
        }
        Ok(out)
    }
}

pub(crate) fn map_summary_row(row: &Row<'_>) -> rusqlite::Result<ClipSummary> {
    let kind_str: String = row.get(2)?;
    let subtype_str: String = row.get(3)?;
    let group_id_opt: Option<i64> = row.get(11)?;
    let is_pinned: i64 = row.get(10)?;
    let use_count: i64 = row.get(12)?;
    let byte_size: i64 = row.get(13)?;
    let pin_order: Option<i64> = row.get(17)?;

    Ok(ClipSummary {
        id: ClipItemId(row.get(0)?),
        content_hash: row.get(1)?,
        kind: ClipKind::parse(&kind_str).unwrap_or(ClipKind::Text),
        subtype: SmartSubtype::parse(&subtype_str),
        detected_lang: row.get(4)?,
        preview_text: row.get(5)?,
        alias: row.get(6)?,
        ocr_text: row.get(7)?,
        thumb_ref: row.get(8)?,
        source_app_name: row.get(9)?,
        is_pinned: is_pinned != 0,
        pin_order,
        group_id: group_id_opt.map(GroupId),
        use_count: use_count.max(0) as u32,
        byte_size: byte_size.max(0) as u64,
        meta_json: row.get(14)?,
        created_at_ms: row.get(15)?,
        updated_at_ms: row.get(16)?,
        match_snippet: None,
    })
}

fn map_search_candidate_row(row: &Row<'_>) -> rusqlite::Result<SearchCandidate> {
    let summary = map_summary_row(row)?;
    let search_text: String = row.get(18)?;
    let pinyin_index: String = row.get(19)?;
    let paste_count: i64 = row.get(20)?;
    let last_pasted_at_ms: Option<i64> = row.get(21)?;
    let paste_apps_json: String = row.get(22)?;
    Ok(SearchCandidate {
        summary,
        search_text,
        pinyin_index,
        paste_count: paste_count.max(0) as u32,
        last_pasted_at_ms,
        paste_apps_json,
    })
}

fn map_clip_item_row(row: &Row<'_>) -> rusqlite::Result<ClipItem> {
    let summary = map_summary_row(row)?;
    let full_text: String = row.get(18)?;
    let payload_inline: Option<String> = row.get(19)?;
    let blob_ref: Option<String> = row.get(20)?;
    Ok(ClipItem {
        summary,
        full_text,
        payload_inline,
        blob_ref,
    })
}

fn append_base_filter_clauses(
    tab: FilterTab,
    group_id: Option<GroupId>,
    exclude_favorites: bool,
    clauses: &mut Vec<String>,
    bind_vals: &mut Vec<rusqlite::types::Value>,
) {
    match tab {
        FilterTab::All | FilterTab::Accounts => {}
        FilterTab::Text => clauses.push("(c.kind = 'text' OR c.kind = 'rich_text')".to_owned()),
        FilterTab::Image => clauses.push("c.kind = 'image'".to_owned()),
        FilterTab::Code => {
            clauses.push(
                "(c.detected_subtype = 'code' OR c.detected_subtype = 'json' OR c.detected_subtype = 'jwt')"
                    .to_owned(),
            );
        }
        FilterTab::Color => clauses.push("c.detected_subtype = 'color'".to_owned()),
        FilterTab::Files => clauses.push("c.kind = 'files'".to_owned()),
        FilterTab::Favorites => clauses.push("c.is_pinned = 1".to_owned()),
    }

    if exclude_favorites {
        clauses.push("c.is_pinned = 0".to_owned());
    }

    if let Some(gid) = group_id {
        bind_vals.push(rusqlite::types::Value::Integer(gid.0));
        clauses.push(format!("c.group_id = ?{}", bind_vals.len()));
    }
}

pub(crate) fn has_non_ascii_cased_char(s: &str) -> bool {
    s.chars()
        .any(|c| !c.is_ascii() && c.to_lowercase().ne(c.to_uppercase()))
}

fn candidate_matches_unicode_tokens(cand: &SearchCandidate, tokens_lower: &[String]) -> bool {
    let search_l = cand.search_text.to_lowercase();
    let preview_l = cand.summary.preview_text.to_lowercase();
    let alias_l = cand.summary.alias.to_lowercase();
    let pinyin_l = cand.pinyin_index.to_lowercase();
    let ocr_l = cand.summary.ocr_text.to_lowercase();
    let app_l = cand
        .summary
        .source_app_name
        .as_deref()
        .unwrap_or("")
        .to_lowercase();

    tokens_lower.iter().all(|tok| {
        search_l.contains(tok)
            || preview_l.contains(tok)
            || alias_l.contains(tok)
            || pinyin_l.contains(tok)
            || ocr_l.contains(tok)
            || app_l.contains(tok)
    })
}

pub(crate) fn escape_like_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn build_fts5_match_expr(tokens: &[&str]) -> Option<String> {
    let mut fts_terms = Vec::new();
    for tok in tokens {
        let cleaned: String = tok
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        if cleaned.chars().count() >= 2 {
            fts_terms.push(format!("\"{cleaned}\"*"));
        }
    }
    if fts_terms.is_empty() {
        None
    } else {
        Some(fts_terms.join(" AND "))
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use cbx_model::BlobStorePort;
    use cbx_storage_blob::BlobStore;
    use zeroize::Zeroizing;

    use super::*;
    use crate::history_repo::NewClipRecord;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Result<Self, std::io::Error> {
            let path = std::env::temp_dir().join(format!(
                "cbx_hist_queries_{label}_{}_{}",
                std::process::id(),
                rand::random::<u64>()
            ));
            std::fs::create_dir_all(&path)?;
            Ok(Self { path })
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn sample_text_rec(hash: &str, text: &str, ts: i64) -> NewClipRecord {
        NewClipRecord {
            content_hash: hash.to_owned(),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: text.to_owned(),
            search_text: text.to_owned(),
            pinyin_index: String::new(),
            payload_inline: Some(format!("cold-inline-{text}")),
            blob_ref: None,
            thumb_ref: None,
            meta_json: "{}".to_owned(),
            source_app_name: Some("Editor".to_owned()),
            source_app_id: None,
            byte_size: text.len() as u64,
            timestamp_ms: ts,
        }
    }

    #[test]
    fn unicode_case_folding_search_recalls_cyrillic_greek_and_diacritics() -> TestResult {
        let dir = TempDirGuard::new("unicode_case_fold")?;
        let key_hex = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
        let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(
            dir.path().join("blobs"),
            Zeroizing::new([0x41; 32]),
        )?);
        let store = HistoryStore::open(&dir.path().join("history.db"), key_hex, blobs)?;

        let id_ru = store.upsert_item(&sample_text_rec("h_ru", "Привет Мир", 100))?;
        let id_de = store.upsert_item(&sample_text_rec("h_de", "Äpfel und Öl", 200))?;
        let id_fr = store.upsert_item(&sample_text_rec("h_fr", "Éclair Café", 300))?;
        let id_gr = store.upsert_item(&sample_text_rec("h_gr", "ΩMEGA Signal", 400))?;

        // Insert newer noise entries beyond small query limit to verify streaming filter recall.
        for i in 0..15 {
            store.upsert_item(&sample_text_rec(
                &format!("h_noise_{i}"),
                &format!("unrelated ascii entry {i}"),
                1_000 + i,
            ))?;
        }

        let ru_hits = store.query_search_candidates(FilterTab::All, None, "привет", false, 5)?;
        assert_eq!(ru_hits.len(), 1);
        assert_eq!(ru_hits[0].summary.id, id_ru);

        let ru_sub = store.query_search_candidates(FilterTab::All, None, "РИВЕТ", false, 5)?;
        assert_eq!(ru_sub.len(), 1);
        assert_eq!(ru_sub[0].summary.id, id_ru);

        let de_hits = store.query_search_candidates(FilterTab::All, None, "äpfel", false, 5)?;
        assert_eq!(de_hits.len(), 1);
        assert_eq!(de_hits[0].summary.id, id_de);

        let fr_hits = store.query_search_candidates(FilterTab::All, None, "éclair", false, 5)?;
        assert_eq!(fr_hits.len(), 1);
        assert_eq!(fr_hits[0].summary.id, id_fr);

        let gr_hits = store.query_search_candidates(FilterTab::All, None, "ωmega", false, 5)?;
        assert_eq!(gr_hits.len(), 1);
        assert_eq!(gr_hits[0].summary.id, id_gr);

        Ok(())
    }

    #[test]
    fn load_hot_candidates_orders_top_pinned_first_then_updated_desc_and_includes_favorites()
    -> TestResult {
        let dir = TempDirGuard::new("hot_candidates")?;
        let key_hex = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
        let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(
            dir.path().join("blobs"),
            Zeroizing::new([0x51; 32]),
        )?);
        let store = HistoryStore::open(&dir.path().join("history.db"), key_hex, blobs)?;

        assert!(store.load_hot_candidates(0)?.is_empty());

        let id_old_pin = store.upsert_item(&sample_text_rec("h_old_pin", "pinned old", 100))?;
        let id_fav = store.upsert_item(&sample_text_rec("h_fav", "favorite item", 200))?;
        let id_recent = store.upsert_item(&sample_text_rec("h_recent", "recent item", 300))?;
        let id_new_pin = store.upsert_item(&sample_text_rec("h_new_pin", "pinned second", 150))?;

        store.pin_item(id_old_pin)?;
        store.pin_item(id_new_pin)?;
        store.toggle_pin(id_fav)?;

        let hot = store.load_hot_candidates(3)?;
        assert_eq!(hot.len(), 3);
        let ids: Vec<ClipItemId> = hot.iter().map(|c| c.summary.id).collect();
        assert_eq!(ids, vec![id_old_pin, id_new_pin, id_recent]);

        let all_hot = store.load_hot_candidates(10)?;
        let all_ids: Vec<ClipItemId> = all_hot.iter().map(|c| c.summary.id).collect();
        assert_eq!(all_ids, vec![id_old_pin, id_new_pin, id_recent, id_fav]);
        assert!(all_hot[3].summary.is_pinned);

        Ok(())
    }
}
