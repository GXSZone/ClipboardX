//! Top-pin slot compaction, favorite toggling, custom collection group CRUD,
//! retention policy eviction, expired OTP cleanup, blob GC, and SQLite space reclamation.

use cbx_model::{ClipItemId, Group, GroupId, PinMoveDirection, RetentionPolicy, StorageError};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::history_repo::HistoryStore;

impl HistoryStore {
    /// Asks SQLite to release non-essential page cache memory during idle standby.
    pub fn shrink_memory(&self) {
        if let Ok(conn) = self.lock_conn() {
            let _ = conn.execute_batch("PRAGMA shrink_memory;");
        }
    }

    /// Flushes committed WAL frames back to `history.db` without blocking active readers.
    /// Intended for graceful shutdown / exit persistence.
    pub fn checkpoint_wal_passive(&self) {
        if let Ok(conn) = self.lock_conn() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
        }
    }

    /// Reclaims freed SQLite pages, truncates the WAL journal, and shrinks SQLite heap memory.
    pub fn reclaim_disk_space(&self) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute_batch(
            "PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA shrink_memory;",
        )
        .map_err(|err| StorageError::Database(format!("reclaim_disk_space failed: {err}")))?;
        Ok(())
    }

    /// Toggles the favorite (`is_pinned`) status of an item and returns the updated state.
    pub fn toggle_pin(&self, id: ClipItemId) -> Result<bool, StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE clip_items SET is_pinned = CASE WHEN is_pinned = 0 THEN 1 ELSE 0 END WHERE id = ?1",
            params![id.0],
        )
        .map_err(|err| StorageError::Database(format!("toggle_pin failed: {err}")))?;

        let pinned: i64 = conn
            .query_row(
                "SELECT is_pinned FROM clip_items WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::Database(format!("read pin state failed: {err}")))?;
        Ok(pinned != 0)
    }

    /// Pins an item into the independent top-pin ordered slot list (`max(pin_order) + 1`).
    /// If already pinned, returns its current `pin_order` unchanged.
    pub fn pin_item(&self, id: ClipItemId) -> Result<i64, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|err| StorageError::Database(format!("pin_item tx failed: {err}")))?;

        let current: Option<Option<i64>> = tx
            .query_row(
                "SELECT pin_order FROM clip_items WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("pin_item lookup failed: {err}")))?;

        let Some(existing_order) = current else {
            return Err(StorageError::NotFound(id.to_string()));
        };
        if let Some(order) = existing_order {
            return Ok(order);
        }

        let max_order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(pin_order), 0) FROM clip_items WHERE pin_order IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::Database(format!("pin_item max query failed: {err}")))?;
        let next_order = max_order + 1;

        tx.execute(
            "UPDATE clip_items SET pin_order = ?1 WHERE id = ?2",
            params![next_order, id.0],
        )
        .map_err(|err| StorageError::Database(format!("pin_item update failed: {err}")))?;

        tx.commit()
            .map_err(|err| StorageError::Database(format!("pin_item commit failed: {err}")))?;
        Ok(next_order)
    }

    /// Removes an item from the top-pin slot list and compacts remaining `pin_order` values
    /// into contiguous `1..=N`. Returns `true` if the item was previously top-pinned.
    pub fn unpin_item(&self, id: ClipItemId) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|err| StorageError::Database(format!("unpin_item tx failed: {err}")))?;

        let updated = tx
            .execute(
                "UPDATE clip_items SET pin_order = NULL WHERE id = ?1 AND pin_order IS NOT NULL",
                params![id.0],
            )
            .map_err(|err| StorageError::Database(format!("unpin_item update failed: {err}")))?;

        if updated > 0 {
            let remaining = load_pinned_ids_tx(&tx)?;
            rewrite_pin_orders_tx(&tx, &remaining)?;
        }

        tx.commit()
            .map_err(|err| StorageError::Database(format!("unpin_item commit failed: {err}")))?;
        Ok(updated > 0)
    }

    /// Reorders a top-pinned item relatively (`Up` / `Down` / `Top`) and compacts slots `1..=N`.
    /// Returns `Ok(None)` if the item is not currently top-pinned.
    pub fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|err| StorageError::Database(format!("move_pinned_item tx failed: {err}")))?;

        let mut pinned = load_pinned_ids_tx(&tx)?;
        let Some(pos) = pinned.iter().position(|&pid| pid == id.0) else {
            return Ok(None);
        };

        let target_pos = match direction {
            PinMoveDirection::Up => pos.saturating_sub(1),
            PinMoveDirection::Down => (pos + 1).min(pinned.len().saturating_sub(1)),
            PinMoveDirection::Top => 0,
        };

        if target_pos != pos {
            let item = pinned.remove(pos);
            pinned.insert(target_pos, item);
        }
        rewrite_pin_orders_tx(&tx, &pinned)?;
        tx.commit().map_err(|err| {
            StorageError::Database(format!("move_pinned_item commit failed: {err}"))
        })?;

        Ok(Some((target_pos + 1) as i64))
    }

    /// Moves a top-pinned item to a specific 0-based slot index and compacts slots `1..=N`.
    /// Returns `Ok(None)` if the item is not currently top-pinned.
    pub fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|err| StorageError::Database(format!("move_pinned_to tx failed: {err}")))?;

        let mut pinned = load_pinned_ids_tx(&tx)?;
        let Some(pos) = pinned.iter().position(|&pid| pid == id.0) else {
            return Ok(None);
        };

        let clamped = target_index.min(pinned.len().saturating_sub(1));
        if clamped != pos {
            let item = pinned.remove(pos);
            pinned.insert(clamped, item);
        }
        rewrite_pin_orders_tx(&tx, &pinned)?;
        tx.commit().map_err(|err| {
            StorageError::Database(format!("move_pinned_to commit failed: {err}"))
        })?;

        Ok(Some((clamped + 1) as i64))
    }

    /// Returns all currently top-pinned item IDs ordered by `pin_order ASC`.
    pub fn list_pinned_ids(&self) -> Result<Vec<ClipItemId>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction()
            .map_err(|err| StorageError::Database(format!("list_pinned_ids tx failed: {err}")))?;
        let ids = load_pinned_ids_tx(&tx)?;
        Ok(ids.into_iter().map(ClipItemId).collect())
    }

    /// Lists all user-defined groups.
    pub fn list_groups(&self) -> Result<Vec<Group>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare("SELECT id, name, color, sort_order, created_at FROM groups ORDER BY sort_order ASC, id ASC")
            .map_err(|err| StorageError::Database(format!("list_groups prepare failed: {err}")))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Group {
                    id: GroupId(row.get(0)?),
                    name: row.get(1)?,
                    color: row.get(2)?,
                    sort_order: row.get(3)?,
                    created_at_ms: row.get(4)?,
                })
            })
            .map_err(|err| StorageError::Database(format!("list_groups failed: {err}")))?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|err| StorageError::Database(err.to_string()))?);
        }
        Ok(out)
    }

    /// Creates a new custom group (or returns the existing group ID with the same name).
    pub fn create_group(&self, name: &str, now_ms: i64) -> Result<GroupId, StorageError> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err(StorageError::Database(
                "group name cannot be empty".to_owned(),
            ));
        }
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT OR IGNORE INTO groups (name, created_at) VALUES (?1, ?2)",
            params![trimmed, now_ms],
        )
        .map_err(|err| StorageError::Database(format!("create_group failed: {err}")))?;

        let id: i64 = conn
            .query_row(
                "SELECT id FROM groups WHERE name = ?1",
                params![trimmed],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::Database(format!("lookup group failed: {err}")))?;
        Ok(GroupId(id))
    }

    /// Assigns (or clears when `None`) the custom group for a history item.
    pub fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "UPDATE clip_items SET group_id = ?1 WHERE id = ?2",
            params![group_id.map(|g| g.0), item_id.0],
        )
        .map_err(|err| StorageError::Database(format!("assign_group failed: {err}")))?;
        Ok(())
    }

    /// Deletes a user group (items remain in history with `group_id = NULL`).
    pub fn delete_group(&self, id: GroupId) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM groups WHERE id = ?1", params![id.0])
            .map_err(|err| StorageError::Database(format!("delete_group failed: {err}")))?;
        Ok(())
    }

    /// Clears all non-favorited, non-top-pinned, and ungrouped history items atomically
    /// inside a single transaction, garbage-collects unreferenced blobs, and reclaims freed
    /// SQLite disk space.
    pub fn clear_unpinned(&self) -> Result<usize, StorageError> {
        let (orphaned, deleted) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction()
                .map_err(|err| StorageError::Database(format!("clear_unpinned tx: {err}")))?;
            let orphaned: Vec<(Option<String>, Option<String>)> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT blob_ref, thumb_ref FROM clip_items
                         WHERE is_pinned = 0 AND pin_order IS NULL AND group_id IS NULL",
                    )
                    .map_err(|err| {
                        StorageError::Database(format!("clear_unpinned prepare: {err}"))
                    })?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|err| {
                        StorageError::Database(format!("clear_unpinned query: {err}"))
                    })?;
                let mut list = Vec::new();
                for row in rows {
                    list.push(row.map_err(|err| StorageError::Database(err.to_string()))?);
                }
                list
            };
            let deleted = tx
                .execute(
                    "DELETE FROM clip_items WHERE is_pinned = 0 AND pin_order IS NULL AND group_id IS NULL",
                    [],
                )
                .map_err(|err| StorageError::Database(format!("clear_unpinned delete: {err}")))?;
            tx.commit()
                .map_err(|err| StorageError::Database(format!("clear_unpinned commit: {err}")))?;
            (orphaned, deleted)
        };

        for (blob_ref, thumb_ref) in orphaned {
            for hash in [blob_ref, thumb_ref].into_iter().flatten() {
                self.gc_blob_if_unreferenced(&hash)?;
            }
        }
        if deleted > 0 {
            let _ = self.reclaim_disk_space();
        }
        Ok(deleted)
    }

    /// Enforces retention limits (`max_days`, `max_items`) while keeping favorited,
    /// top-pinned, and grouped items permanently exempt. A value of `0` disables the
    /// corresponding limit (`0` for both means never auto-prune).
    pub fn prune_retention(
        &self,
        policy: &RetentionPolicy,
        now_ms: i64,
    ) -> Result<usize, StorageError> {
        let prune_by_days = policy.max_days > 0;
        let prune_by_items = policy.max_items > 0;
        if !prune_by_days && !prune_by_items {
            return Ok(0);
        }

        let cutoff_ms = now_ms - (policy.max_days as i64) * 86_400_000;
        let mut conditions = Vec::new();
        let mut bind_vals: Vec<rusqlite::types::Value> = Vec::new();
        if prune_by_days {
            bind_vals.push(rusqlite::types::Value::Integer(cutoff_ms));
            conditions.push(format!("updated_at < ?{}", bind_vals.len()));
        }
        if prune_by_items {
            bind_vals.push(rusqlite::types::Value::Integer(policy.max_items as i64));
            conditions.push(format!(
                "id NOT IN (
                   SELECT id FROM clip_items
                   WHERE is_pinned = 0 AND pin_order IS NULL AND group_id IS NULL
                   ORDER BY updated_at DESC
                   LIMIT ?{}
                 )",
                bind_vals.len()
            ));
        }
        let sql = format!(
            "SELECT id, blob_ref, thumb_ref
             FROM clip_items
             WHERE is_pinned = 0 AND pin_order IS NULL AND group_id IS NULL
               AND ({})",
            conditions.join(" OR ")
        );

        let candidates: Vec<(i64, Option<String>, Option<String>)> = {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|err| StorageError::Database(format!("prune prepare failed: {err}")))?;

            let rows = stmt
                .query_map(rusqlite::params_from_iter(bind_vals), |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .map_err(|err| StorageError::Database(format!("prune query failed: {err}")))?;

            let mut list = Vec::new();
            for row in rows {
                list.push(row.map_err(|err| StorageError::Database(err.to_string()))?);
            }
            list
        };

        if candidates.is_empty() {
            return Ok(0);
        }

        let deleted = candidates.len();
        {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction()
                .map_err(|err| StorageError::Database(format!("prune tx failed: {err}")))?;
            for (id, _, _) in &candidates {
                tx.execute("DELETE FROM clip_items WHERE id = ?1", params![id])
                    .map_err(|err| StorageError::Database(format!("prune delete failed: {err}")))?;
            }
            tx.commit()
                .map_err(|err| StorageError::Database(format!("prune commit failed: {err}")))?;
        }

        for (_, blob_ref, thumb_ref) in candidates {
            for hash in [blob_ref, thumb_ref].into_iter().flatten() {
                self.gc_blob_if_unreferenced(&hash)?;
            }
        }

        let _ = self.reclaim_disk_space();
        Ok(deleted)
    }

    /// Deletes expired OTP/verification code entries older than `cutoff_updated_ms`
    /// while preserving favorited, top-pinned, and grouped entries.
    pub fn purge_expired_otp(&self, cutoff_updated_ms: i64) -> Result<usize, StorageError> {
        let candidates: Vec<(i64, Option<String>, Option<String>, String)> = {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(
                    "SELECT id, blob_ref, thumb_ref, meta_json
                     FROM clip_items
                     WHERE is_pinned = 0 AND pin_order IS NULL AND group_id IS NULL
                       AND updated_at <= ?1
                       AND meta_json LIKE '%\"is_otp\":true%'",
                )
                .map_err(|err| StorageError::Database(format!("purge_otp prepare: {err}")))?;
            let rows = stmt
                .query_map(params![cutoff_updated_ms], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(|err| StorageError::Database(format!("purge_otp query: {err}")))?;
            let mut list: Vec<(i64, Option<String>, Option<String>, String)> = Vec::new();
            for row in rows {
                let item = row.map_err(|err| StorageError::Database(err.to_string()))?;
                let is_otp = serde_json::from_str::<serde_json::Value>(&item.3)
                    .ok()
                    .and_then(|v| v["is_otp"].as_bool())
                    .unwrap_or(false);
                if is_otp {
                    list.push(item);
                }
            }
            list
        };

        if candidates.is_empty() {
            return Ok(0);
        }

        let deleted = candidates.len();
        {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction()
                .map_err(|err| StorageError::Database(format!("purge_otp tx: {err}")))?;
            for (id, _, _, _) in &candidates {
                tx.execute("DELETE FROM clip_items WHERE id = ?1", params![id])
                    .map_err(|err| StorageError::Database(format!("purge_otp delete: {err}")))?;
            }
            tx.commit()
                .map_err(|err| StorageError::Database(format!("purge_otp commit: {err}")))?;
        }

        for (_, blob_ref, thumb_ref, _) in candidates {
            for hash in [blob_ref, thumb_ref].into_iter().flatten() {
                self.gc_blob_if_unreferenced(&hash)?;
            }
        }
        let _ = self.reclaim_disk_space();
        Ok(deleted)
    }

    pub(crate) fn gc_blob_if_unreferenced(&self, hash: &str) -> Result<(), StorageError> {
        let count: i64 = {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT count(*) FROM clip_items WHERE blob_ref = ?1 OR thumb_ref = ?1",
                params![hash],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::Database(format!("gc ref check failed: {err}")))?
        };
        if count == 0 {
            self.blobs().remove_if_exists(hash)?;
        }
        Ok(())
    }
}

pub(crate) fn load_pinned_ids_tx(tx: &Transaction<'_>) -> Result<Vec<i64>, StorageError> {
    let mut stmt = tx
        .prepare(
            "SELECT id FROM clip_items
             WHERE pin_order IS NOT NULL
             ORDER BY pin_order ASC, id ASC",
        )
        .map_err(|err| StorageError::Database(format!("load pinned ids prepare: {err}")))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, i64>(0))
        .map_err(|err| StorageError::Database(format!("load pinned ids query: {err}")))?;
    let mut ids = Vec::new();
    for r in rows {
        ids.push(r.map_err(|err| StorageError::Database(err.to_string()))?);
    }
    Ok(ids)
}

pub(crate) fn rewrite_pin_orders_tx(
    tx: &Transaction<'_>,
    ordered_ids: &[i64],
) -> Result<(), StorageError> {
    for (idx, &item_id) in ordered_ids.iter().enumerate() {
        let slot = (idx + 1) as i64;
        tx.execute(
            "UPDATE clip_items SET pin_order = ?1 WHERE id = ?2",
            params![slot, item_id],
        )
        .map_err(|err| StorageError::Database(format!("rewrite pin_order failed: {err}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use cbx_model::{BlobStorePort, ClipKind, SmartSubtype};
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
                "cbx_hist_maint_{label}_{}_{}",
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

    fn sample_rec(
        hash: &str,
        text: &str,
        ts: i64,
        blob_ref: Option<String>,
        meta_json: &str,
    ) -> NewClipRecord {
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
            meta_json: meta_json.to_owned(),
            source_app_name: Some("Editor".to_owned()),
            source_app_id: None,
            byte_size: text.len() as u64,
            timestamp_ms: ts,
        }
    }

    #[test]
    fn clear_unpinned_update_text_record_and_otp_purge_preserve_protected_items() -> TestResult {
        let dir = TempDirGuard::new("tx_atomicity")?;
        let key_hex = "0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20";
        let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(
            dir.path().join("blobs"),
            Zeroizing::new([0x21; 32]),
        )?);
        let store = HistoryStore::open(&dir.path().join("history.db"), key_hex, blobs)?;

        let b_unpinned = store.blobs().put_bytes(b"unpinned blob payload")?;
        let b_pinned = store.blobs().put_bytes(b"pinned blob payload")?;
        let _unpinned_id = store.upsert_item(&sample_rec(
            "h_unp",
            "unpinned",
            1_000,
            Some(b_unpinned.clone()),
            "{}",
        ))?;
        let pinned_id = store.upsert_item(&sample_rec(
            "h_pin",
            "pinned",
            2_000,
            Some(b_pinned.clone()),
            "{}",
        ))?;
        store.pin_item(pinned_id)?;

        assert_eq!(store.clear_unpinned()?, 1);
        assert!(store.blobs().get_bytes(&b_unpinned).is_err());
        assert_eq!(store.blobs().get_bytes(&b_pinned)?, b"pinned blob payload");

        // update_text_record duplicate merge commits UPDATE + DELETE in a single transaction,
        // compacts remaining pin_order, and GCs the replaced blob.
        let b_merge = store.blobs().put_bytes(b"merge source blob")?;
        let id_target =
            store.upsert_item(&sample_rec("h_dup_target", "target", 3_000, None, "{}"))?;
        let id_source = store.upsert_item(&sample_rec(
            "h_dup_src",
            "source",
            4_000,
            Some(b_merge.clone()),
            "{}",
        ))?;
        store.pin_item(id_source)?;
        let id_pin_tail = store.upsert_item(&sample_rec("h_tail", "tail", 5_000, None, "{}"))?;
        store.pin_item(id_pin_tail)?;

        let merged_id = store.update_text_record(
            id_source,
            &sample_rec("h_dup_target", "target", 9_000, None, "{}"),
        )?;
        assert_eq!(merged_id, id_target);
        assert!(store.get_item(id_source).is_err());
        assert!(store.blobs().get_bytes(&b_merge).is_err());
        let target_item = store.get_item(id_target)?;
        assert_eq!(target_item.summary.use_count, 2);
        assert_eq!(target_item.summary.updated_at_ms, 9_000);
        assert_eq!(store.list_pinned_ids()?, vec![pinned_id, id_pin_tail]);
        assert_eq!(store.get_item(id_pin_tail)?.summary.pin_order, Some(2));

        // Grouped OTP item survives purge_expired_otp while ungrouped expired OTP is removed.
        let grp = store.create_group("Ops", 10_000)?;
        let otp_grouped = store.upsert_item(&sample_rec(
            "h_otp_grp",
            "123456",
            1_000,
            None,
            "{\"is_otp\":true}",
        ))?;
        store.assign_group(otp_grouped, Some(grp))?;
        let _otp_ephemeral = store.upsert_item(&sample_rec(
            "h_otp_tmp",
            "654321",
            1_000,
            None,
            "{\"is_otp\":true}",
        ))?;
        assert_eq!(store.purge_expired_otp(2_000)?, 1);
        assert!(store.get_item(otp_grouped).is_ok());

        Ok(())
    }
}
