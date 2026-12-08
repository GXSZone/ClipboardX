//! Standard plaintext SQLite 3 clipboard history write repository, one-time legacy encrypted
//! database migration hook, deduplication, in-place record updates, and archive imports.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use cbx_model::{
    BlobStorePort, ClipItemId, ClipKind, ClipSummary, GroupId, SmartSubtype, StorageError,
};
use rusqlite::{Connection, OptionalExtension, params};

use crate::crypto::{BlobStore, CryptoKeys};
use crate::history_maintenance::{load_pinned_ids_tx, rewrite_pin_orders_tx};
use crate::history_queries::map_summary_row;
use crate::legacy_decrypt::{
    is_plaintext_or_new_sqlite_file, migrate_legacy_history_db_to_plaintext,
};
use crate::migrations::migrate_history_db;

const MAX_TRACKED_PASTE_APPS: usize = 32;
const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Input record produced by the content parser engine before persistence.
#[derive(Debug, Clone)]
pub struct NewClipRecord {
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
    pub timestamp_ms: i64,
}

/// Metadata options used when importing an archived record idempotently.
#[derive(Debug, Clone, Copy)]
pub struct ImportClipOptions<'a> {
    pub is_pinned: bool,
    pub pin_order: Option<i64>,
    pub group_id: Option<GroupId>,
    pub alias: &'a str,
    pub ocr_text: &'a str,
    pub created_at_ms: i64,
}

/// Standard plaintext SQLite 3 history repository (`history.db`).
#[derive(Clone)]
pub struct HistoryStore {
    conn: Arc<Mutex<Connection>>,
    blobs: Arc<dyn BlobStorePort>,
}

impl HistoryStore {
    /// Opens (or creates) a standard plaintext SQLite 3 `history.db` directly with zero OS keyring
    /// involvement and strict in-memory temporary tables (`PRAGMA temp_store = MEMORY`).
    ///
    /// Rejects non-plaintext legacy encrypted files; production startup should call
    /// [`Self::open_with_legacy_migration`] to perform automatic one-time shadow decryption.
    pub fn open(db_path: &Path, blobs: Arc<dyn BlobStorePort>) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                StorageError::Database(format!("create db directory failed: {err}"))
            })?;
        }

        if !is_plaintext_or_new_sqlite_file(db_path)? {
            return Err(StorageError::Crypto(
                "history.db is a legacy encrypted database; open via open_with_legacy_migration"
                    .to_owned(),
            ));
        }

        let conn = Connection::open(db_path)
            .map_err(|err| StorageError::Database(format!("open sqlite failed: {err}")))?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|err| {
                StorageError::Database(format!("set history.db busy_timeout failed: {err}"))
            })?;

        let pragma_sql = format!(
            "PRAGMA busy_timeout = {SQLITE_BUSY_TIMEOUT_MS}; PRAGMA auto_vacuum = INCREMENTAL; PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON; PRAGMA cache_size = -1024; PRAGMA temp_store = MEMORY;"
        );
        conn.execute_batch(&pragma_sql).map_err(|err| {
            StorageError::Database(format!(
                "configure plaintext history.db pragmas failed: {err}"
            ))
        })?;

        let _: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
            .map_err(|err| {
                StorageError::Database(format!("verify plaintext history.db header failed: {err}"))
            })?;

        migrate_history_db(&conn)?;

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            blobs,
        })
    }

    /// Opens a standard plaintext `history.db` directly in 0ms without invoking `load_legacy_keys`,
    /// or performs a one-time crash-safe shadow decryption migration when `db_path` lacks the
    /// 16-byte `"SQLite format 3\0"` plaintext header.
    ///
    /// Returns `(store, migrated_from_legacy_encrypted)`.
    pub fn open_with_legacy_migration(
        db_path: &Path,
        blobs: Arc<BlobStore>,
        load_legacy_keys: impl FnOnce() -> Result<CryptoKeys, StorageError>,
    ) -> Result<(Self, bool), StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                StorageError::Database(format!("create db directory failed: {err}"))
            })?;
        }

        let migrated = if is_plaintext_or_new_sqlite_file(db_path)? {
            false
        } else {
            let legacy_keys = load_legacy_keys()?;
            migrate_legacy_history_db_to_plaintext(db_path, &blobs, &legacy_keys)?;
            true
        };

        let blobs_port: Arc<dyn BlobStorePort> = blobs;
        let store = Self::open(db_path, blobs_port)?;
        Ok((store, migrated))
    }

    /// Returns the attached content-addressed encrypted blob store port.
    pub fn blobs(&self) -> &Arc<dyn BlobStorePort> {
        &self.blobs
    }

    /// Queries the active SQLite connection's `PRAGMA temp_store` mode (`2` = `MEMORY`).
    pub fn pragma_temp_store(&self) -> Result<i64, StorageError> {
        let conn = self.lock_conn()?;
        conn.query_row("PRAGMA temp_store;", [], |r| r.get(0))
            .map_err(|err| StorageError::Database(format!("query temp_store failed: {err}")))
    }

    /// Fast-path deduplication check by `content_hash`: when an existing item matches,
    /// increments `use_count` (and bumps `updated_at` if `move_to_top` is `true`) in a single
    /// transaction and returns its updated [`ClipSummary`], allowing callers to skip expensive
    /// image transcoding or thumbnail generation on duplicate copies.
    pub fn touch_if_content_hash_exists(
        &self,
        content_hash: &str,
        now_ms: i64,
        move_to_top: bool,
    ) -> Result<Option<ClipSummary>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction().map_err(|err| {
            StorageError::Database(format!("touch_if_content_hash_exists tx failed: {err}"))
        })?;
        let existing_id: Option<i64> = tx
            .query_row(
                "SELECT id FROM clip_items WHERE content_hash = ?1",
                params![content_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| {
                StorageError::Database(format!("touch_if_content_hash_exists lookup: {err}"))
            })?;

        let Some(id) = existing_id else {
            return Ok(None);
        };

        if move_to_top {
            tx.execute(
                "UPDATE clip_items
                 SET updated_at = ?1,
                     use_count = use_count + 1
                 WHERE id = ?2",
                params![now_ms, id],
            )
            .map_err(|err| {
                StorageError::Database(format!("touch_if_content_hash_exists bump: {err}"))
            })?;
        } else {
            tx.execute(
                "UPDATE clip_items
                 SET use_count = use_count + 1
                 WHERE id = ?1",
                params![id],
            )
            .map_err(|err| {
                StorageError::Database(format!("touch_if_content_hash_exists bump: {err}"))
            })?;
        }

        let summary = tx
            .query_row(
                "SELECT id, content_hash, kind, detected_subtype, detected_lang,
                        preview_text, alias, ocr_text, thumb_ref, source_app_name,
                        is_pinned, group_id, use_count, byte_size, meta_json,
                        created_at, updated_at, pin_order
                 FROM clip_items
                 WHERE id = ?1",
                params![id],
                map_summary_row,
            )
            .map_err(|err| {
                StorageError::Database(format!("touch_if_content_hash_exists summary: {err}"))
            })?;

        tx.commit().map_err(|err| {
            StorageError::Database(format!("touch_if_content_hash_exists commit: {err}"))
        })?;
        Ok(Some(summary))
    }

    /// Inserts a new item or bumps an existing duplicate (`content_hash`) to the top,
    /// preserving `is_pinned`, `group_id`, `alias`, and `ocr_text`.
    pub fn upsert_item(&self, rec: &NewClipRecord) -> Result<ClipItemId, StorageError> {
        let conn = self.lock_conn()?;
        let existing_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM clip_items WHERE content_hash = ?1",
                params![rec.content_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("dedup lookup failed: {err}")))?;

        if let Some(id) = existing_id {
            conn.execute(
                "UPDATE clip_items
                 SET updated_at = ?1,
                     use_count = use_count + 1,
                     source_app_name = COALESCE(?2, source_app_name),
                     source_app_id = COALESCE(?3, source_app_id)
                 WHERE id = ?4",
                params![rec.timestamp_ms, rec.source_app_name, rec.source_app_id, id],
            )
            .map_err(|err| StorageError::Database(format!("dedup bump failed: {err}")))?;
            return Ok(ClipItemId(id));
        }

        conn.execute(
            "INSERT INTO clip_items (
                content_hash, kind, detected_subtype, detected_lang,
                preview_text, search_text, pinyin_index,
                payload_inline, blob_ref, thumb_ref, meta_json,
                source_app_name, source_app_id, byte_size, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)",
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
                rec.byte_size as i64,
                rec.timestamp_ms,
            ],
        )
        .map_err(|err| StorageError::Database(format!("insert clip item failed: {err}")))?;

        Ok(ClipItemId(conn.last_insert_rowid()))
    }

    /// Records a paste or copy invocation for frecency and per-app contextual search ranking.
    /// When `move_to_top` is `true` and the item is not pinned (`pin_order IS NULL`), promotes its
    /// `updated_at` timestamp above all other unpinned items while leaving pinned order untouched.
    /// Returns `true` if the item's `updated_at` was promoted to the top of the unpinned list.
    pub fn record_paste_usage(
        &self,
        id: ClipItemId,
        target_app_name: Option<&str>,
        now_ms: i64,
        move_to_top: bool,
    ) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let row: Option<(String, Option<i64>)> = conn
            .query_row(
                "SELECT paste_apps_json, pin_order FROM clip_items WHERE id = ?1",
                params![id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("record_paste_usage lookup: {err}")))?;

        let Some((existing_json, pin_order)) = row else {
            return Err(StorageError::NotFound(id.to_string()));
        };

        let next_apps_json = update_paste_apps_json(&existing_json, target_app_name);
        let should_promote = move_to_top && pin_order.is_none();
        if should_promote {
            let max_other_unpinned: Option<i64> = conn
                .query_row(
                    "SELECT MAX(updated_at) FROM clip_items WHERE pin_order IS NULL AND id != ?1",
                    params![id.0],
                    |r| r.get(0),
                )
                .map_err(|err| {
                    StorageError::Database(format!("record_paste_usage max unpinned: {err}"))
                })?;
            let promoted_at =
                max_other_unpinned.map_or(now_ms, |max_ts| now_ms.max(max_ts.saturating_add(1)));
            conn.execute(
                "UPDATE clip_items
                 SET paste_count = paste_count + 1,
                     last_pasted_at = ?1,
                     paste_apps_json = ?2,
                     updated_at = ?3
                 WHERE id = ?4",
                params![now_ms, next_apps_json, promoted_at, id.0],
            )
            .map_err(|err| StorageError::Database(format!("record_paste_usage promote: {err}")))?;
        } else {
            conn.execute(
                "UPDATE clip_items
                 SET paste_count = paste_count + 1,
                     last_pasted_at = ?1,
                     paste_apps_json = ?2
                 WHERE id = ?3",
                params![now_ms, next_apps_json, id.0],
            )
            .map_err(|err| StorageError::Database(format!("record_paste_usage update: {err}")))?;
        }
        Ok(should_promote)
    }

    /// Updates an item's searchable alias/note.
    pub fn update_alias(&self, id: ClipItemId, alias: &str) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE clip_items SET alias = ?1 WHERE id = ?2",
            params![alias, id.0],
        )
        .map_err(|err| StorageError::Database(format!("update_alias failed: {err}")))?;
        Ok(())
    }

    /// Updates an existing text/rich-text item's content in place, refreshing its subtype,
    /// preview, searchable text, pinyin index, and inline/blob payload. If another record
    /// already owns the resulting `content_hash`, merges cleanly inside a single transaction
    /// and returns that record's ID.
    pub fn update_text_record(
        &self,
        id: ClipItemId,
        rec: &NewClipRecord,
    ) -> Result<ClipItemId, StorageError> {
        let (old_blob, duplicate_id): (Option<String>, Option<i64>) = {
            let mut conn = self.lock_conn()?;
            let tx = conn.transaction().map_err(|err| {
                StorageError::Database(format!("update_text_record tx failed: {err}"))
            })?;
            let existing_meta: Option<(Option<String>, Option<i64>)> = tx
                .query_row(
                    "SELECT blob_ref, pin_order FROM clip_items WHERE id = ?1",
                    params![id.0],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|err| StorageError::Database(format!("load old blob failed: {err}")))?;
            let (old_blob, old_pin_order) = existing_meta.unwrap_or((None, None));

            let duplicate_id: Option<i64> = tx
                .query_row(
                    "SELECT id FROM clip_items WHERE content_hash = ?1 AND id != ?2",
                    params![rec.content_hash, id.0],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|err| StorageError::Database(format!("check dup hash failed: {err}")))?;

            if let Some(dup_id) = duplicate_id {
                tx.execute(
                    "UPDATE clip_items SET updated_at = ?1, use_count = use_count + 1 WHERE id = ?2",
                    params![rec.timestamp_ms, dup_id],
                )
                .map_err(|err| StorageError::Database(format!("bump dup item failed: {err}")))?;
                tx.execute("DELETE FROM clip_items WHERE id = ?1", params![id.0])
                    .map_err(|err| {
                        StorageError::Database(format!("remove merged source item failed: {err}"))
                    })?;
                if old_pin_order.is_some() {
                    let remaining = load_pinned_ids_tx(&tx)?;
                    rewrite_pin_orders_tx(&tx, &remaining)?;
                }
            } else {
                tx.execute(
                    "UPDATE clip_items
                     SET content_hash = ?1,
                         kind = ?2,
                         detected_subtype = ?3,
                         detected_lang = ?4,
                         preview_text = ?5,
                         search_text = ?6,
                         pinyin_index = ?7,
                         payload_inline = ?8,
                         blob_ref = ?9,
                         meta_json = ?10,
                         byte_size = ?11,
                         updated_at = ?12
                     WHERE id = ?13",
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
                        rec.meta_json,
                        rec.byte_size as i64,
                        rec.timestamp_ms,
                        id.0,
                    ],
                )
                .map_err(|err| {
                    StorageError::Database(format!("update_text_record failed: {err}"))
                })?;
            }
            tx.commit().map_err(|err| {
                StorageError::Database(format!("update_text_record commit failed: {err}"))
            })?;
            (old_blob, duplicate_id)
        };

        if let Some(old_ref) = old_blob
            && rec.blob_ref.as_deref() != Some(old_ref.as_str())
        {
            self.gc_blob_if_unreferenced(&old_ref)?;
        }

        Ok(ClipItemId(duplicate_id.unwrap_or(id.0)))
    }

    /// Persists recognized OCR text for an image item, keeping the FTS5 index synchronized.
    pub fn update_ocr_text(&self, id: ClipItemId, ocr_text: &str) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE clip_items SET ocr_text = ?1 WHERE id = ?2",
            params![ocr_text.trim(), id.0],
        )
        .map_err(|err| StorageError::Database(format!("update_ocr_text failed: {err}")))?;
        Ok(())
    }

    /// Inserts an archived record idempotently by `content_hash`, preserving `pin_order`
    /// when present in newer `.cbx` archives while staying backwards-compatible with legacy exports.
    /// Existing items keep their current alias, pin state, and group assignment while filling blanks.
    /// Returns `Ok(true)` if inserted as a new row, or `Ok(false)` if merged/skipped.
    pub fn import_item_with_options(
        &self,
        rec: &NewClipRecord,
        opts: &ImportClipOptions<'_>,
    ) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        let existing: Option<(i64, String, String, Option<i64>)> = conn
            .query_row(
                "SELECT id, alias, ocr_text, pin_order FROM clip_items WHERE content_hash = ?1",
                params![rec.content_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("import lookup failed: {err}")))?;

        if let Some((id, cur_alias, cur_ocr, cur_pin_order)) = existing {
            let next_alias = if cur_alias.is_empty() {
                opts.alias
            } else {
                &cur_alias
            };
            let next_ocr = if cur_ocr.is_empty() {
                opts.ocr_text
            } else {
                &cur_ocr
            };
            let next_pin_order = cur_pin_order.or(opts.pin_order);
            if next_alias != cur_alias || next_ocr != cur_ocr || next_pin_order != cur_pin_order {
                conn.execute(
                    "UPDATE clip_items SET alias = ?1, ocr_text = ?2, pin_order = ?3 WHERE id = ?4",
                    params![next_alias, next_ocr, next_pin_order, id],
                )
                .map_err(|err| StorageError::Database(format!("import merge failed: {err}")))?;
            }
            return Ok(false);
        }

        conn.execute(
            "INSERT INTO clip_items (
                content_hash, kind, detected_subtype, detected_lang,
                preview_text, search_text, pinyin_index, ocr_text, alias,
                payload_inline, blob_ref, thumb_ref, meta_json,
                source_app_name, source_app_id, is_pinned, pin_order, group_id,
                byte_size, created_at, updated_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                rec.content_hash,
                rec.kind.as_str(),
                rec.subtype.as_str(),
                rec.detected_lang,
                rec.preview_text,
                rec.search_text,
                rec.pinyin_index,
                opts.ocr_text,
                opts.alias,
                rec.payload_inline,
                rec.blob_ref,
                rec.thumb_ref,
                rec.meta_json,
                rec.source_app_name,
                rec.source_app_id,
                i64::from(opts.is_pinned),
                opts.pin_order,
                opts.group_id.map(|g| g.0),
                rec.byte_size as i64,
                opts.created_at_ms,
                rec.timestamp_ms,
            ],
        )
        .map_err(|err| StorageError::Database(format!("import insert failed: {err}")))?;

        Ok(true)
    }

    /// Deletes a single item, compacts remaining top-pin slots if the deleted item was top-pinned,
    /// and garbage-collects unreferenced encrypted blobs.
    pub fn delete_item(&self, id: ClipItemId) -> Result<(), StorageError> {
        let orphaned = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction()
                .map_err(|err| StorageError::Database(format!("delete_item tx failed: {err}")))?;
            let refs: Option<(Option<String>, Option<String>, Option<i64>)> = tx
                .query_row(
                    "SELECT blob_ref, thumb_ref, pin_order FROM clip_items WHERE id = ?1",
                    params![id.0],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(|err| StorageError::Database(format!("read blob refs failed: {err}")))?;

            tx.execute("DELETE FROM clip_items WHERE id = ?1", params![id.0])
                .map_err(|err| StorageError::Database(format!("delete_item failed: {err}")))?;

            if refs
                .as_ref()
                .is_some_and(|(_, _, pin_order)| pin_order.is_some())
            {
                let remaining = load_pinned_ids_tx(&tx)?;
                rewrite_pin_orders_tx(&tx, &remaining)?;
            }

            tx.commit().map_err(|err| {
                StorageError::Database(format!("delete_item commit failed: {err}"))
            })?;

            refs.map(|(blob_ref, thumb_ref, _)| (blob_ref, thumb_ref))
        };

        if let Some((blob_ref, thumb_ref)) = orphaned {
            for candidate in [blob_ref, thumb_ref].into_iter().flatten() {
                self.gc_blob_if_unreferenced(&candidate)?;
            }
        }
        Ok(())
    }

    pub(crate) fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.conn
            .lock()
            .map_err(|_| StorageError::Database("history db mutex poisoned".to_owned()))
    }
}

fn update_paste_apps_json(existing_json: &str, target_app_name: Option<&str>) -> String {
    let mut counts: HashMap<String, u32> = serde_json::from_str(existing_json).unwrap_or_default();
    if let Some(app) = target_app_name.map(str::trim).filter(|s| !s.is_empty()) {
        let key = app.to_ascii_lowercase();
        let entry = counts.entry(key).or_insert(0);
        *entry = entry.saturating_add(1);
    }
    if counts.len() > MAX_TRACKED_PASTE_APPS {
        let mut pairs: Vec<(String, u32)> = counts.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        pairs.truncate(MAX_TRACKED_PASTE_APPS);
        counts = pairs.into_iter().collect();
    }
    serde_json::to_string(&counts).unwrap_or_else(|_| "{}".to_owned())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::mpsc;

    use cbx_model::FilterTab;

    use super::*;
    use crate::crypto::BlobStore;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Result<Self, std::io::Error> {
            let path = std::env::temp_dir().join(format!(
                "cbx_hist_repo_{label}_{}_{}",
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

    fn sample_text_rec(hash: &str, text: &str, ts: i64, blob_ref: Option<String>) -> NewClipRecord {
        NewClipRecord {
            content_hash: hash.to_owned(),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: text.to_owned(),
            search_text: text.to_owned(),
            pinyin_index: String::new(),
            payload_inline: blob_ref.is_none().then(|| text.to_owned()),
            blob_ref,
            thumb_ref: None,
            meta_json: "{}".to_owned(),
            source_app_name: Some("Editor".to_owned()),
            source_app_id: None,
            byte_size: text.len() as u64,
            timestamp_ms: ts,
        }
    }

    #[test]
    fn history_db_sets_busy_timeout_memory_temp_store_and_waits_out_transient_write_lock()
    -> TestResult {
        let dir = TempDirGuard::new("busy_timeout")?;
        let db_path = dir.path().join("history.db");
        let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
        let store = HistoryStore::open(&db_path, blobs)?;

        assert_eq!(store.pragma_temp_store()?, 2);
        {
            let conn = store.lock_conn()?;
            let timeout_ms: i64 = conn.query_row("PRAGMA busy_timeout;", [], |r| r.get(0))?;
            assert_eq!(timeout_ms, 5_000);
        }

        let (tx, rx) = mpsc::channel();
        let lock_path = db_path.clone();
        let locker = std::thread::spawn(move || -> Result<(), String> {
            let conn = Connection::open(&lock_path).map_err(|e| e.to_string())?;
            conn.execute_batch("BEGIN IMMEDIATE;")
                .map_err(|e| e.to_string())?;
            tx.send(()).map_err(|e| e.to_string())?;
            std::thread::sleep(Duration::from_millis(150));
            conn.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
            Ok(())
        });

        rx.recv()?;
        let rec = sample_text_rec(&"a".repeat(64), "hello busy timeout", 1_000, None);
        store.upsert_item(&rec)?;

        let locker_res = locker
            .join()
            .map_err(|_| std::io::Error::other("locker thread panicked"))?;
        locker_res.map_err(std::io::Error::other)?;
        assert_eq!(store.total_count()?, 1);

        Ok(())
    }

    #[test]
    fn touch_if_content_hash_exists_and_query_summary_rows_only_and_checkpoint_wal() -> TestResult {
        let dir = TempDirGuard::new("touch_and_summary_fastpath")?;
        let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
        let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

        assert!(
            store
                .touch_if_content_hash_exists("missing_hash", 1_000, true)?
                .is_none()
        );

        let id1 = store.upsert_item(&sample_text_rec("hash_a", "alpha", 1_000, None))?;
        let id2 = store.upsert_item(&sample_text_rec("hash_b", "beta", 2_000, None))?;

        // move_to_top = false increments use_count without changing updated_at.
        let touched_stay = store
            .touch_if_content_hash_exists("hash_a", 5_000, false)?
            .ok_or("expected hash_a hit")?;
        assert_eq!(touched_stay.id, id1);
        assert_eq!(touched_stay.use_count, 2);
        assert_eq!(touched_stay.updated_at_ms, 1_000);

        // move_to_top = true bumps updated_at and promotes item above id2.
        let touched_top = store
            .touch_if_content_hash_exists("hash_a", 6_000, true)?
            .ok_or("expected hash_a hit")?;
        assert_eq!(touched_top.use_count, 3);
        assert_eq!(touched_top.updated_at_ms, 6_000);

        let rows = store.query_summary_rows_only(FilterTab::All, None, true, 10)?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].id, id1);
        assert_eq!(rows[1].id, id2);

        // Passive WAL checkpoint flushes cleanly without error and persists across reopen.
        store.checkpoint_wal_passive();
        drop(store);

        let blobs2: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
        let reopened = HistoryStore::open(&dir.path().join("history.db"), blobs2)?;
        assert_eq!(reopened.total_count()?, 2);

        Ok(())
    }
}
