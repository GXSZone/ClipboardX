//! Encrypted `history.db` repository with `PRAGMA temp_store = MEMORY`,
//! partial-index blob GC, single-SQL group counts, and favorite+account-preserving quick clear.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use cbx_model::{
    BlobHash, ClipItemId, ClipKind, ClipRowMeta, ColdClipDetail, Group, GroupId, SemanticInsights,
    SmartSubtype, StorageError,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use zeroize::Zeroizing;

use crate::migrations::migrate_history_db;

const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Input payload inserted into `history.db` by `cbx-engine`.
#[derive(Debug, Clone)]
pub struct NewClipInput {
    pub content_hash: String,
    pub kind: ClipKind,
    pub subtype: SmartSubtype,
    pub detected_lang: Option<String>,
    pub preview_text: String,
    pub search_text: String,
    pub pinyin_index: String,
    pub payload_inline: Option<String>,
    pub blob_ref: Option<String>,
    pub thumb_ref: Option<String>,
    pub meta_json: String,
    pub source_app_name: Option<String>,
    pub source_app_id: Option<String>,
    pub byte_size: u64,
    pub is_sensitive: bool,
    pub timestamp_ms: i64,
}

/// Summary returned by [`HistoryRepository::clear_history_keep_favorites_and_accounts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickClearReport {
    pub deleted_items: usize,
    pub preserved_favorites: usize,
    pub preserved_account_clips: usize,
}

/// Single-threaded SQLCipher encrypted history repository owned exclusively by `cbx-sqlite-io`.
pub struct HistoryRepository {
    conn: Connection,
}

impl HistoryRepository {
    /// Opens or creates an encrypted `history.db` with `PRAGMA temp_store = MEMORY` enforced.
    pub fn open(db_path: &Path, db_key_hex: &str) -> Result<Self, StorageError> {
        if db_key_hex.len() != 64 || !db_key_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(StorageError::Crypto(
                "invalid history.db key: expected 64 ASCII hex chars".to_owned(),
            ));
        }
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| StorageError::Database(format!("create db dir failed: {e}")))?;
        }
        let conn = Connection::open(db_path)
            .map_err(|e| StorageError::Database(format!("open history.db failed: {e}")))?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|e| StorageError::Database(format!("set busy_timeout failed: {e}")))?;

        let pragma_sql = Zeroizing::new(format!(
            "PRAGMA cipher = 'chacha20'; \
             PRAGMA key = \"x'{db_key_hex}'\"; \
             PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}; \
             PRAGMA auto_vacuum = INCREMENTAL; \
             PRAGMA journal_mode = WAL; \
             PRAGMA synchronous = NORMAL; \
             PRAGMA foreign_keys = ON; \
             PRAGMA cache_size = -4096; \
             PRAGMA temp_store = MEMORY;"
        ));
        conn.execute_batch(&pragma_sql)
            .map_err(|e| StorageError::Crypto(format!("unlock history.db failed: {e}")))?;
        let _: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(|e| StorageError::Crypto(format!("verify history.db key failed: {e}")))?;

        migrate_history_db(&conn)?;
        Ok(Self { conn })
    }

    /// Returns the active SQLite `PRAGMA temp_store` mode (`2` == `MEMORY`).
    pub fn temp_store_mode(&self) -> Result<i64, StorageError> {
        self.conn
            .query_row("PRAGMA temp_store", [], |r| r.get(0))
            .map_err(|e| StorageError::Database(e.to_string()))
    }

    /// Runs `EXPLAIN QUERY PLAN` for contract tests verifying zero accidental full table scans.
    pub fn explain_query_plan(&self, sql: &str) -> Result<Vec<String>, StorageError> {
        let mut stmt = self
            .conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(3))
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StorageError::Database(e.to_string()))?);
        }
        Ok(out)
    }

    pub fn shrink_memory(&self) {
        let _ = self.conn.execute_batch("PRAGMA shrink_memory;");
    }

    pub fn checkpoint_wal_passive(&self) {
        let _ = self.conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
    }

    /// Upserts a clipboard entry by `content_hash` and returns its `ClipItemId`.
    pub fn upsert_clip(&mut self, rec: &NewClipInput) -> Result<ClipItemId, StorageError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let existing: Option<i64> = tx
            .query_row(
                "SELECT id FROM clip_items WHERE content_hash = ?1",
                params![rec.content_hash],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| StorageError::Database(e.to_string()))?;

        let id = if let Some(id) = existing {
            tx.execute(
                "UPDATE clip_items SET updated_at = ?1, use_count = use_count + 1 WHERE id = ?2",
                params![rec.timestamp_ms, id],
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
            id
        } else {
            tx.execute(
                "INSERT INTO clip_items (
                    content_hash, kind, detected_subtype, detected_lang, preview_text,
                    search_text, pinyin_index, payload_inline, blob_ref, thumb_ref,
                    meta_json, source_app_name, source_app_id, byte_size, is_sensitive,
                    created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?16)",
                params![
                    rec.content_hash,
                    rec.kind.as_str(),
                    rec.subtype.as_str(),
                    rec.detected_lang,
                    rec.preview_text,
                    rec.search_text,
                    rec.pinyin_index,
                    rec.payload_inline,
                    rec.blob_ref,
                    rec.thumb_ref,
                    rec.meta_json,
                    rec.source_app_name,
                    rec.source_app_id,
                    i64::try_from(rec.byte_size).unwrap_or(i64::MAX),
                    i32::from(rec.is_sensitive),
                    rec.timestamp_ms,
                ],
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
            tx.last_insert_rowid()
        };
        tx.commit()
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(ClipItemId(id))
    }

    fn map_hot_row(r: &Row<'_>) -> rusqlite::Result<(ClipRowMeta, String, String, String)> {
        let id = ClipItemId(r.get(0)?);
        let kind_raw: String = r.get(1)?;
        let sub_raw: String = r.get(2)?;
        let lang: Option<String> = r.get(3)?;
        let preview: String = r.get(4)?;
        let alias: String = r.get(5)?;
        let group_id: Option<i64> = r.get(6)?;
        let pin_order: Option<i64> = r.get(7)?;
        let is_fav: i64 = r.get(8)?;
        let has_ocr: i64 = r.get(9)?;
        let is_sens_col: i64 = r.get(10)?;
        let meta_json: String = r.get(11)?;
        let source_app: Option<String> = r.get(12)?;
        let byte_size: i64 = r.get(13)?;
        let thumb_ref: Option<String> = r.get(14)?;
        let created_at_ms: i64 = r.get(15)?;
        let updated_at_ms: i64 = r.get(16)?;
        let pinyin: String = r.get(17)?;
        let ocr_text: String = r.get(18)?;

        let insights = if meta_json.len() <= 2 && meta_json == "{}" {
            None
        } else {
            serde_json::from_str::<SemanticInsights>(&meta_json).ok()
        };
        let is_sensitive = is_sens_col != 0
            || insights
                .as_ref()
                .is_some_and(SemanticInsights::is_sensitive);
        let is_otp = insights.as_ref().is_some_and(SemanticInsights::is_otp);
        let masked_title = insights
            .as_ref()
            .and_then(|i| i.sensitive.as_ref())
            .map(|s| Arc::<str>::from(s.masked_preview.as_str()));

        let meta = ClipRowMeta {
            id,
            kind: ClipKind::parse(&kind_raw).unwrap_or(ClipKind::Text),
            subtype: SmartSubtype::parse(&sub_raw),
            detected_lang: lang.map(Arc::from),
            title: Arc::from(preview.as_str()),
            subtitle: Arc::from(source_app.as_deref().unwrap_or("")),
            masked_title,
            alias: (!alias.is_empty()).then(|| Arc::from(alias.as_str())),
            group_id: group_id.map(GroupId),
            pin_order,
            is_favorite: is_fav != 0,
            has_ocr: has_ocr != 0,
            is_sensitive,
            is_otp,
            byte_size: byte_size.max(0) as u64,
            thumb_hash: thumb_ref.as_deref().and_then(BlobHash::from_hex),
            match_snippet: None,
            created_at_ms,
            updated_at_ms,
        };
        Ok((meta, preview, pinyin, ocr_text))
    }

    /// Loads a single hot row by primary key (`O(1)`) for incremental `HotIndex` updates.
    pub fn load_hot_row(
        &self,
        id: ClipItemId,
    ) -> Result<Option<(ClipRowMeta, String, String, String)>, StorageError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, kind, detected_subtype, detected_lang, preview_text, alias,
                        group_id, pin_order, is_pinned, (ocr_text != ''), is_sensitive,
                        meta_json, source_app_name, byte_size, thumb_ref, created_at,
                        updated_at, pinyin_index, ocr_text
                 FROM clip_items
                 WHERE id = ?1",
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        stmt.query_row(params![id.0], Self::map_hot_row)
            .optional()
            .map_err(|e| StorageError::Database(e.to_string()))
    }

    /// Hydrates up to `limit` hot metadata rows (default `5,000`) using two partial-index scans
    /// (`idx_items_pin_order` + `idx_items_unpinned_updated`) to eliminate full-table sort scans.
    pub fn hydrate_hot_rows(
        &self,
        limit: usize,
    ) -> Result<Vec<(ClipRowMeta, String, String, String)>, StorageError> {
        let mut out = Vec::with_capacity(limit.min(512));
        {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT id, kind, detected_subtype, detected_lang, preview_text, alias,
                            group_id, pin_order, is_pinned, (ocr_text != ''), is_sensitive,
                            meta_json, source_app_name, byte_size, thumb_ref, created_at,
                            updated_at, pinyin_index, ocr_text
                     FROM clip_items
                     WHERE pin_order IS NOT NULL
                     ORDER BY pin_order ASC, updated_at DESC
                     LIMIT ?1",
                )
                .map_err(|e| StorageError::Database(e.to_string()))?;
            let rows = stmt
                .query_map(params![limit as i64], Self::map_hot_row)
                .map_err(|e| StorageError::Database(e.to_string()))?;
            for row in rows {
                out.push(row.map_err(|e| StorageError::Database(e.to_string()))?);
            }
        }
        let remaining = limit.saturating_sub(out.len());
        if remaining > 0 {
            let mut stmt = self
                .conn
                .prepare_cached(
                    "SELECT id, kind, detected_subtype, detected_lang, preview_text, alias,
                            group_id, pin_order, is_pinned, (ocr_text != ''), is_sensitive,
                            meta_json, source_app_name, byte_size, thumb_ref, created_at,
                            updated_at, pinyin_index, ocr_text
                     FROM clip_items
                     WHERE pin_order IS NULL
                     ORDER BY updated_at DESC
                     LIMIT ?1",
                )
                .map_err(|e| StorageError::Database(e.to_string()))?;
            let rows = stmt
                .query_map(params![remaining as i64], Self::map_hot_row)
                .map_err(|e| StorageError::Database(e.to_string()))?;
            for row in rows {
                out.push(row.map_err(|e| StorageError::Database(e.to_string()))?);
            }
        }
        Ok(out)
    }

    /// Loads cold detail payload on demand by primary key (`O(1)` PK lookup).
    pub fn load_cold_detail(&self, id: ClipItemId) -> Result<Option<ColdClipDetail>, StorageError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT content_hash, search_text, ocr_text, payload_inline,
                        blob_ref, thumb_ref, meta_json, use_count
                 FROM clip_items WHERE id = ?1",
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;

        stmt.query_row(params![id.0], |r| {
            let hash_hex: String = r.get(0)?;
            let full_text: String = r.get(1)?;
            let ocr_text: String = r.get(2)?;
            let payload_inline: Option<String> = r.get(3)?;
            let blob_ref: Option<String> = r.get(4)?;
            let thumb_ref: Option<String> = r.get(5)?;
            let meta_json: String = r.get(6)?;
            let use_count: i64 = r.get(7)?;
            Ok(ColdClipDetail {
                id,
                content_hash: BlobHash::from_hex(&hash_hex).unwrap_or(BlobHash([0u8; 32])),
                full_text: Arc::from(full_text),
                ocr_text: Arc::from(ocr_text),
                payload_inline: payload_inline.map(Arc::from),
                blob_ref: blob_ref.map(Arc::from),
                thumb_ref: thumb_ref.map(Arc::from),
                meta_json: Arc::from(meta_json),
                use_count: use_count.max(0) as u32,
            })
        })
        .optional()
        .map_err(|e| StorageError::Database(e.to_string()))
    }

    /// Single-query grouped item counts replacing the legacy N+1 5,000-row scan.
    pub fn group_item_counts(&self) -> Result<BTreeMap<GroupId, usize>, StorageError> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT group_id, COUNT(*) FROM clip_items WHERE group_id IS NOT NULL GROUP BY group_id",
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((GroupId(r.get(0)?), r.get::<_, i64>(1)? as usize))
            })
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let mut counts = BTreeMap::new();
        for row in rows {
            let (gid, cnt) = row.map_err(|e| StorageError::Database(e.to_string()))?;
            counts.insert(gid, cnt);
        }
        Ok(counts)
    }

    pub fn set_favorite(&self, id: ClipItemId, favorite: bool) -> Result<(), StorageError> {
        self.conn
            .execute(
                "UPDATE clip_items SET is_pinned = ?1 WHERE id = ?2",
                params![i32::from(favorite), id.0],
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(())
    }

    pub fn delete_clip(&self, id: ClipItemId) -> Result<bool, StorageError> {
        let affected = self
            .conn
            .execute("DELETE FROM clip_items WHERE id = ?1", params![id.0])
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(affected > 0)
    }

    /// Deletes a clip and returns any `(blob_ref, thumb_ref)` hashes it held so callers can
    /// immediately garbage-collect unreferenced CAS blobs without leaking disk space.
    pub fn delete_clip_returning_blobs(
        &mut self,
        id: ClipItemId,
    ) -> Result<(bool, Vec<String>), StorageError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let refs: Option<(Option<String>, Option<String>)> = tx
            .query_row(
                "SELECT blob_ref, thumb_ref FROM clip_items WHERE id = ?1",
                params![id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let affected = tx
            .execute("DELETE FROM clip_items WHERE id = ?1", params![id.0])
            .map_err(|e| StorageError::Database(e.to_string()))?;
        tx.commit()
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let mut blobs = Vec::new();
        if let Some((b, t)) = refs {
            if let Some(h) = b {
                blobs.push(h);
            }
            if let Some(h) = t
                && !blobs.contains(&h)
            {
                blobs.push(h);
            }
        }
        Ok((affected > 0, blobs))
    }

    /// Checks via partial indexes whether any surviving clip still references `hash`.
    pub fn is_blob_referenced(&self, hash: &str) -> Result<bool, StorageError> {
        let in_blob: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM clip_items WHERE blob_ref = ?1)",
                params![hash],
                |r| r.get(0),
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        if in_blob {
            return Ok(true);
        }
        self.conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM clip_items WHERE thumb_ref = ?1)",
                params![hash],
                |r| r.get(0),
            )
            .map_err(|e| StorageError::Database(e.to_string()))
    }

    pub fn record_paste_use(&self, id: ClipItemId, now_ms: i64) -> Result<(), StorageError> {
        self.record_paste_use_with_policy(id, now_ms, true)
    }

    pub fn record_paste_use_with_policy(
        &self,
        id: ClipItemId,
        now_ms: i64,
        move_to_top: bool,
    ) -> Result<(), StorageError> {
        if move_to_top {
            self.conn
                .execute(
                    "UPDATE clip_items
                     SET use_count = use_count + 1,
                         paste_count = paste_count + 1,
                         last_pasted_at = ?1,
                         updated_at = ?1
                     WHERE id = ?2",
                    params![now_ms, id.0],
                )
                .map_err(|e| StorageError::Database(e.to_string()))?;
        } else {
            self.conn
                .execute(
                    "UPDATE clip_items
                     SET use_count = use_count + 1,
                         paste_count = paste_count + 1,
                         last_pasted_at = ?1
                     WHERE id = ?2",
                    params![now_ms, id.0],
                )
                .map_err(|e| StorageError::Database(e.to_string()))?;
        }
        Ok(())
    }

    pub fn save_ocr_text(&self, id: ClipItemId, ocr_text: &str) -> Result<(), StorageError> {
        self.conn
            .execute(
                "UPDATE clip_items SET ocr_text = ?1 WHERE id = ?2",
                params![ocr_text, id.0],
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        Ok(())
    }

    /// One-click clear history preserving:
    /// 1. All favorites (`is_pinned != 0`) and top-pinned clips (`pin_order IS NOT NULL`),
    /// 2. All sensitive/account-credential clips (`is_sensitive != 0`, indexed),
    /// 3. The entire isolated `vault.db` account vault (never touched by history operations).
    pub fn clear_history_keep_favorites_and_accounts(
        &mut self,
    ) -> Result<QuickClearReport, StorageError> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let deleted = tx
            .execute(
                "DELETE FROM clip_items
                 WHERE pin_order IS NULL
                   AND is_pinned = 0
                   AND is_sensitive = 0
                   AND meta_json NOT LIKE '%\"sensitive_credential\"%'",
                [],
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let preserved_favorites: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM clip_items WHERE is_pinned != 0 OR pin_order IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let preserved_account_clips: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM clip_items
                 WHERE is_pinned = 0
                   AND pin_order IS NULL
                   AND (is_sensitive != 0 OR meta_json LIKE '%\"sensitive_credential\"%')",
                [],
                |r| r.get(0),
            )
            .map_err(|e| StorageError::Database(e.to_string()))?;
        tx.commit()
            .map_err(|e| StorageError::Database(e.to_string()))?;

        Ok(QuickClearReport {
            deleted_items: deleted,
            preserved_favorites: preserved_favorites.max(0) as usize,
            preserved_account_clips: preserved_account_clips.max(0) as usize,
        })
    }

    /// Returns the authoritative set of all referenced blob & thumbnail hashes using partial indexes
    /// (`idx_items_blob_ref` / `idx_items_thumb_ref`), ensuring cold history blobs are never GC'd.
    pub fn referenced_blob_hashes(&self) -> Result<HashSet<String>, StorageError> {
        let mut refs = HashSet::new();
        for sql in [
            "SELECT blob_ref FROM clip_items WHERE blob_ref IS NOT NULL",
            "SELECT thumb_ref FROM clip_items WHERE thumb_ref IS NOT NULL",
        ] {
            let mut stmt = self
                .conn
                .prepare_cached(sql)
                .map_err(|e| StorageError::Database(e.to_string()))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| StorageError::Database(e.to_string()))?;
            for h in rows {
                refs.insert(h.map_err(|e| StorageError::Database(e.to_string()))?);
            }
        }
        Ok(refs)
    }

    pub fn list_groups(&self) -> Result<Vec<Group>, StorageError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, name, color, sort_order, created_at FROM groups ORDER BY sort_order ASC, id ASC")
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Group {
                    id: GroupId(r.get(0)?),
                    name: r.get(1)?,
                    color: r.get(2)?,
                    sort_order: r.get(3)?,
                    created_at_ms: r.get(4)?,
                })
            })
            .map_err(|e| StorageError::Database(e.to_string()))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| StorageError::Database(e.to_string()))?);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(tag: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("cbx-sql-{tag}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn sample_clip(hash: &str, text: &str, sensitive: bool) -> NewClipInput {
        NewClipInput {
            content_hash: hash.to_owned(),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: text.to_owned(),
            search_text: text.to_owned(),
            pinyin_index: String::new(),
            payload_inline: None,
            blob_ref: None,
            thumb_ref: None,
            meta_json: if sensitive {
                r#"{"tags":["sensitive_credential"]}"#.to_owned()
            } else {
                "{}".to_owned()
            },
            source_app_name: Some("Code".to_owned()),
            source_app_id: None,
            byte_size: text.len() as u64,
            is_sensitive: sensitive,
            timestamp_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn temp_store_is_memory_and_partial_indexes_avoid_full_table_scan() {
        let path = temp_db("pragma-index");
        let key = "11".repeat(32);
        let repo = HistoryRepository::open(&path, &key).ok();
        assert!(repo.is_some());
        if let Some(repo) = repo {
            assert_eq!(repo.temp_store_mode().ok(), Some(2));
            let plan_blob = repo
                .explain_query_plan("SELECT blob_ref FROM clip_items WHERE blob_ref IS NOT NULL")
                .ok()
                .unwrap_or_default()
                .join(" | ");
            assert!(
                plan_blob.contains("idx_items_blob_ref"),
                "expected partial index idx_items_blob_ref, got: {plan_blob}"
            );
            let plan_group = repo
                .explain_query_plan(
                    "SELECT group_id, COUNT(*) FROM clip_items WHERE group_id IS NOT NULL GROUP BY group_id",
                )
                .ok()
                .unwrap_or_default()
                .join(" | ");
            assert!(
                plan_group.contains("idx_items_group_updated"),
                "expected group index, got: {plan_group}"
            );
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn quick_clear_preserves_favorites_and_account_credential_clips() {
        let path = temp_db("quick-clear");
        let key = "22".repeat(32);
        let repo = HistoryRepository::open(&path, &key).ok();
        assert!(repo.is_some());
        if let Some(mut repo) = repo {
            let normal = repo.upsert_clip(&sample_clip(&"a".repeat(64), "normal note", false));
            let fav = repo.upsert_clip(&sample_clip(&"b".repeat(64), "fav snippet", false));
            let acct =
                repo.upsert_clip(&sample_clip(&"c".repeat(64), "sk-live-secret-token", true));
            assert!(normal.is_ok() && fav.is_ok() && acct.is_ok());
            if let Ok(fav_id) = fav {
                assert!(repo.set_favorite(fav_id, true).is_ok());
            }

            let report = repo.clear_history_keep_favorites_and_accounts().ok();
            assert_eq!(
                report,
                Some(QuickClearReport {
                    deleted_items: 1,
                    preserved_favorites: 1,
                    preserved_account_clips: 1,
                })
            );
            let remaining = repo.hydrate_hot_rows(100).ok().unwrap_or_default();
            assert_eq!(remaining.len(), 2);
            assert!(
                remaining
                    .iter()
                    .all(|(m, _, _, _)| m.is_protected_from_quick_clear())
            );
        }
        let _ = std::fs::remove_file(&path);
    }
}
