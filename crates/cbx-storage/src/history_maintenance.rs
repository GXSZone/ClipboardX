//! Top-pin slot compaction, favorite toggling, custom collection group CRUD,
//! retention policy eviction, expired OTP cleanup, multi-table reference-counted blob GC,
//! and SQLite space reclamation.

use std::collections::BTreeSet;

use cbx_model::{
    ClipItemId, Group, GroupId, PinMoveDirection, RetentionPolicy, StorageError, SyncOpKind, UuidV7,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;

use crate::history_formats::append_sync_oplog_tx;
use crate::history_repo::{HistoryStore, current_unix_ms, tombstone_item_tx};

const UNPROTECTED_ACTIVE_CLAUSE: &str = "
    lifecycle_state = 'active'
    AND is_pinned = 0
    AND pin_order IS NULL
    AND group_id IS NULL
    AND NOT EXISTS (SELECT 1 FROM item_tags WHERE item_id = clip_items.id)
";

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

    /// Toggles the favorite (`is_pinned`) status of an active item, updating `hlc_clock` and
    /// appending a `Metadata` synchronization oplog entry in the same transaction.
    pub fn toggle_pin(&self, id: ClipItemId) -> Result<bool, StorageError> {
        let now_ms = current_unix_ms();
        let hlc = self.next_hlc_sortable(now_ms);
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::Database(format!("toggle_pin tx failed: {err}")))?;

        let row: Option<(String, i64)> = tx
            .query_row(
                "SELECT COALESCE(sync_uuid, ''), is_pinned
                 FROM clip_items
                 WHERE id = ?1 AND lifecycle_state = 'active'",
                params![id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("toggle_pin lookup failed: {err}")))?;

        let Some((cur_uuid, cur_pinned)) = row else {
            return Err(StorageError::NotFound(id.to_string()));
        };
        let sync_uuid = ensure_uuid(cur_uuid, now_ms);
        let next_pinned = i64::from(cur_pinned == 0);

        tx.execute(
            "UPDATE clip_items SET is_pinned = ?1, sync_uuid = ?2, hlc_clock = ?3 WHERE id = ?4",
            params![next_pinned, sync_uuid, hlc, id.0],
        )
        .map_err(|err| StorageError::Database(format!("toggle_pin failed: {err}")))?;

        let payload = json!({ "field": "is_pinned", "value": next_pinned != 0 }).to_string();
        append_sync_oplog_tx(
            &tx,
            &sync_uuid,
            SyncOpKind::Metadata,
            &hlc,
            &payload,
            now_ms,
        )?;

        tx.commit()
            .map_err(|err| StorageError::Database(format!("toggle_pin commit failed: {err}")))?;
        Ok(next_pinned != 0)
    }

    /// Pins an active item into the independent top-pin ordered slot list (`max(pin_order) + 1`),
    /// recording a `Metadata` oplog entry in the same transaction.
    /// If already pinned, returns its current `pin_order` unchanged.
    pub fn pin_item(&self, id: ClipItemId) -> Result<i64, StorageError> {
        let now_ms = current_unix_ms();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::Database(format!("pin_item tx failed: {err}")))?;

        let current: Option<(String, Option<i64>)> = tx
            .query_row(
                "SELECT COALESCE(sync_uuid, ''), pin_order
                 FROM clip_items
                 WHERE id = ?1 AND lifecycle_state = 'active'",
                params![id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("pin_item lookup failed: {err}")))?;

        let Some((cur_uuid, existing_order)) = current else {
            return Err(StorageError::NotFound(id.to_string()));
        };
        if let Some(order) = existing_order {
            return Ok(order);
        }

        let max_order: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(pin_order), 0)
                 FROM clip_items
                 WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::Database(format!("pin_item max query failed: {err}")))?;
        let next_order = max_order + 1;
        let sync_uuid = ensure_uuid(cur_uuid, now_ms);
        let hlc = self.next_hlc_sortable(now_ms);

        tx.execute(
            "UPDATE clip_items SET pin_order = ?1, sync_uuid = ?2, hlc_clock = ?3 WHERE id = ?4",
            params![next_order, sync_uuid, hlc, id.0],
        )
        .map_err(|err| StorageError::Database(format!("pin_item update failed: {err}")))?;

        let payload = json!({ "field": "pin_order", "value": next_order }).to_string();
        append_sync_oplog_tx(
            &tx,
            &sync_uuid,
            SyncOpKind::Metadata,
            &hlc,
            &payload,
            now_ms,
        )?;

        tx.commit()
            .map_err(|err| StorageError::Database(format!("pin_item commit failed: {err}")))?;
        Ok(next_order)
    }

    /// Removes an active item from the top-pin slot list, compacts remaining `pin_order` values
    /// into contiguous `1..=N`, and records a `Metadata` oplog entry.
    /// Returns `true` if the item was previously top-pinned.
    pub fn unpin_item(&self, id: ClipItemId) -> Result<bool, StorageError> {
        let now_ms = current_unix_ms();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::Database(format!("unpin_item tx failed: {err}")))?;

        let existing: Option<(String, Option<i64>)> = tx
            .query_row(
                "SELECT COALESCE(sync_uuid, ''), pin_order
                 FROM clip_items
                 WHERE id = ?1 AND lifecycle_state = 'active'",
                params![id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("unpin_item lookup failed: {err}")))?;

        let Some((cur_uuid, Some(_))) = existing else {
            return Ok(false);
        };

        let sync_uuid = ensure_uuid(cur_uuid, now_ms);
        let hlc = self.next_hlc_sortable(now_ms);
        tx.execute(
            "UPDATE clip_items SET pin_order = NULL, sync_uuid = ?1, hlc_clock = ?2 WHERE id = ?3",
            params![sync_uuid, hlc, id.0],
        )
        .map_err(|err| StorageError::Database(format!("unpin_item update failed: {err}")))?;

        let remaining = load_pinned_ids_tx(&tx)?;
        rewrite_pin_orders_tx(&tx, &remaining)?;

        let payload = json!({ "field": "pin_order", "value": serde_json::Value::Null }).to_string();
        append_sync_oplog_tx(
            &tx,
            &sync_uuid,
            SyncOpKind::Metadata,
            &hlc,
            &payload,
            now_ms,
        )?;

        tx.commit()
            .map_err(|err| StorageError::Database(format!("unpin_item commit failed: {err}")))?;
        Ok(true)
    }

    /// Reorders a top-pinned active item relatively (`Up` / `Down` / `Top`), compacts slots `1..=N`,
    /// and records a `Metadata` oplog entry. Returns `Ok(None)` if not currently top-pinned.
    pub fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, StorageError> {
        let now_ms = current_unix_ms();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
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

        let next_slot = (target_pos + 1) as i64;
        record_pin_move_oplog_tx(&tx, self, id.0, next_slot, now_ms)?;

        tx.commit().map_err(|err| {
            StorageError::Database(format!("move_pinned_item commit failed: {err}"))
        })?;

        Ok(Some(next_slot))
    }

    /// Moves a top-pinned active item to a specific 0-based slot index, compacts slots `1..=N`,
    /// and records a `Metadata` oplog entry. Returns `Ok(None)` if not currently top-pinned.
    pub fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, StorageError> {
        let now_ms = current_unix_ms();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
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

        let next_slot = (clamped + 1) as i64;
        record_pin_move_oplog_tx(&tx, self, id.0, next_slot, now_ms)?;

        tx.commit().map_err(|err| {
            StorageError::Database(format!("move_pinned_to commit failed: {err}"))
        })?;

        Ok(Some(next_slot))
    }

    /// Returns all currently top-pinned active item IDs ordered by `pin_order ASC`.
    pub fn list_pinned_ids(&self) -> Result<Vec<ClipItemId>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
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

    /// Assigns (or clears when `None`) the custom group for an active history item and appends
    /// a `Metadata` synchronization oplog entry in the same transaction.
    pub fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), StorageError> {
        let now_ms = current_unix_ms();
        let hlc = self.next_hlc_sortable(now_ms);
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::Database(format!("assign_group tx failed: {err}")))?;

        let cur_uuid: Option<String> = tx
            .query_row(
                "SELECT COALESCE(sync_uuid, '')
                 FROM clip_items
                 WHERE id = ?1 AND lifecycle_state = 'active'",
                params![item_id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| StorageError::Database(format!("assign_group lookup: {err}")))?;

        let Some(cur_uuid) = cur_uuid else {
            return Err(StorageError::NotFound(item_id.to_string()));
        };
        let sync_uuid = ensure_uuid(cur_uuid, now_ms);

        tx.execute(
            "UPDATE clip_items SET group_id = ?1, sync_uuid = ?2, hlc_clock = ?3 WHERE id = ?4",
            params![group_id.map(|g| g.0), sync_uuid, hlc, item_id.0],
        )
        .map_err(|err| StorageError::Database(format!("assign_group failed: {err}")))?;

        let payload = json!({ "field": "group_id", "value": group_id.map(|g| g.0) }).to_string();
        append_sync_oplog_tx(
            &tx,
            &sync_uuid,
            SyncOpKind::Metadata,
            &hlc,
            &payload,
            now_ms,
        )?;
        tx.commit()
            .map_err(|err| StorageError::Database(format!("assign_group commit: {err}")))?;
        Ok(())
    }

    /// Deletes a user group (items remain in history with `group_id = NULL`).
    pub fn delete_group(&self, id: GroupId) -> Result<(), StorageError> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM groups WHERE id = ?1", params![id.0])
            .map_err(|err| StorageError::Database(format!("delete_group failed: {err}")))?;
        Ok(())
    }

    /// Tombstones all unprotected active history items (non-favorited, non-top-pinned, ungrouped,
    /// and untagged) atomically inside a single transaction, records `Tombstone` oplog rows,
    /// garbage-collects unreferenced `.blob` files, and reclaims freed SQLite disk space.
    pub fn clear_unpinned(&self) -> Result<usize, StorageError> {
        let now_ms = current_unix_ms();
        let (orphaned, deleted) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::Database(format!("clear_unpinned tx: {err}")))?;
            let targets: Vec<(i64, String)> = {
                let sql = format!(
                    "SELECT id, COALESCE(sync_uuid, '')
                     FROM clip_items
                     WHERE {UNPROTECTED_ACTIVE_CLAUSE}"
                );
                let mut stmt = tx.prepare(&sql).map_err(|err| {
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

            let mut blobs = BTreeSet::new();
            for (id, cur_uuid) in &targets {
                let sync_uuid = ensure_uuid(cur_uuid.clone(), now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                for h in tombstone_item_tx(&tx, *id, &sync_uuid, &hlc, now_ms)? {
                    blobs.insert(h);
                }
            }
            let count = targets.len();
            tx.commit()
                .map_err(|err| StorageError::Database(format!("clear_unpinned commit: {err}")))?;
            (blobs, count)
        };

        for hash in orphaned {
            self.gc_blob_if_unreferenced(&hash)?;
        }
        if deleted > 0 {
            let _ = self.reclaim_disk_space();
        }
        Ok(deleted)
    }

    /// Enforces retention limits (`max_days`, `max_items`) over unprotected active entries while
    /// keeping favorited, top-pinned, grouped, and tagged items permanently exempt. A value of `0`
    /// disables the corresponding limit (`0` for both means never auto-prune).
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
                   WHERE {UNPROTECTED_ACTIVE_CLAUSE}
                   ORDER BY updated_at DESC
                   LIMIT ?{}
                 )",
                bind_vals.len()
            ));
        }
        let sql = format!(
            "SELECT id, COALESCE(sync_uuid, '')
             FROM clip_items
             WHERE {UNPROTECTED_ACTIVE_CLAUSE}
               AND ({})",
            conditions.join(" OR ")
        );

        let candidates: Vec<(i64, String)> = {
            let conn = self.lock_conn()?;
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|err| StorageError::Database(format!("prune prepare failed: {err}")))?;

            let rows = stmt
                .query_map(rusqlite::params_from_iter(bind_vals), |r| {
                    Ok((r.get(0)?, r.get(1)?))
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
        let orphaned = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::Database(format!("prune tx failed: {err}")))?;
            let mut blobs = BTreeSet::new();
            for (id, cur_uuid) in &candidates {
                let sync_uuid = ensure_uuid(cur_uuid.clone(), now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                for h in tombstone_item_tx(&tx, *id, &sync_uuid, &hlc, now_ms)? {
                    blobs.insert(h);
                }
            }
            tx.commit()
                .map_err(|err| StorageError::Database(format!("prune commit failed: {err}")))?;
            blobs
        };

        for hash in orphaned {
            self.gc_blob_if_unreferenced(&hash)?;
        }

        let _ = self.reclaim_disk_space();
        Ok(deleted)
    }

    /// Tombstones expired OTP/verification code entries older than `cutoff_updated_ms`
    /// while preserving favorited, top-pinned, grouped, and tagged entries.
    pub fn purge_expired_otp(&self, cutoff_updated_ms: i64) -> Result<usize, StorageError> {
        let now_ms = current_unix_ms().max(cutoff_updated_ms);
        let candidates: Vec<(i64, String)> = {
            let conn = self.lock_conn()?;
            let sql = format!(
                "SELECT id, COALESCE(sync_uuid, ''), meta_json
                 FROM clip_items
                 WHERE {UNPROTECTED_ACTIVE_CLAUSE}
                   AND updated_at <= ?1
                   AND meta_json LIKE '%\"is_otp\":true%'"
            );
            let mut stmt = conn
                .prepare(&sql)
                .map_err(|err| StorageError::Database(format!("purge_otp prepare: {err}")))?;
            let rows = stmt
                .query_map(params![cutoff_updated_ms], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(|err| StorageError::Database(format!("purge_otp query: {err}")))?;
            let mut list = Vec::new();
            for row in rows {
                let (id, uuid, meta) =
                    row.map_err(|err| StorageError::Database(err.to_string()))?;
                let is_otp = serde_json::from_str::<serde_json::Value>(&meta)
                    .ok()
                    .and_then(|v| v["is_otp"].as_bool())
                    .unwrap_or(false);
                if is_otp {
                    list.push((id, uuid));
                }
            }
            list
        };

        if candidates.is_empty() {
            return Ok(0);
        }

        let deleted = candidates.len();
        let orphaned = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::Database(format!("purge_otp tx: {err}")))?;
            let mut blobs = BTreeSet::new();
            for (id, cur_uuid) in &candidates {
                let sync_uuid = ensure_uuid(cur_uuid.clone(), now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                for h in tombstone_item_tx(&tx, *id, &sync_uuid, &hlc, now_ms)? {
                    blobs.insert(h);
                }
            }
            tx.commit()
                .map_err(|err| StorageError::Database(format!("purge_otp commit: {err}")))?;
            blobs
        };

        for hash in orphaned {
            self.gc_blob_if_unreferenced(&hash)?;
        }
        let _ = self.reclaim_disk_space();
        Ok(deleted)
    }

    pub(crate) fn gc_blob_if_unreferenced(&self, hash: &str) -> Result<(), StorageError> {
        let count: i64 = {
            let conn = self.lock_conn()?;
            conn.query_row(
                "SELECT (
                    (SELECT count(*) FROM clip_items WHERE blob_ref = ?1 OR thumb_ref = ?1)
                    +
                    (SELECT count(*) FROM item_formats WHERE blob_hash = ?1)
                 )",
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

fn ensure_uuid(cur: String, now_ms: i64) -> String {
    if cur.is_empty() {
        UuidV7::generate(now_ms).to_string()
    } else {
        cur
    }
}

fn record_pin_move_oplog_tx(
    tx: &Transaction<'_>,
    store: &HistoryStore,
    item_id: i64,
    next_slot: i64,
    now_ms: i64,
) -> Result<(), StorageError> {
    let cur_uuid: String = tx
        .query_row(
            "SELECT COALESCE(sync_uuid, '') FROM clip_items WHERE id = ?1",
            params![item_id],
            |r| r.get(0),
        )
        .map_err(|err| StorageError::Database(format!("read pin move uuid: {err}")))?;
    let sync_uuid = ensure_uuid(cur_uuid, now_ms);
    let hlc = store.next_hlc_sortable(now_ms);
    tx.execute(
        "UPDATE clip_items SET sync_uuid = ?1, hlc_clock = ?2 WHERE id = ?3",
        params![sync_uuid, hlc, item_id],
    )
    .map_err(|err| StorageError::Database(format!("update pin move hlc: {err}")))?;
    let payload = json!({ "field": "pin_order", "value": next_slot }).to_string();
    append_sync_oplog_tx(tx, &sync_uuid, SyncOpKind::Metadata, &hlc, &payload, now_ms)
}

pub(crate) fn load_pinned_ids_tx(tx: &Transaction<'_>) -> Result<Vec<i64>, StorageError> {
    let mut stmt = tx
        .prepare(
            "SELECT id FROM clip_items
             WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL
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

    use super::*;
    use crate::crypto::BlobStore;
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
            formats: Vec::new(),
        }
    }

    #[test]
    fn clear_unpinned_update_text_record_and_otp_purge_preserve_protected_items() -> TestResult {
        let dir = TempDirGuard::new("tx_atomicity")?;
        let blobs: Arc<dyn BlobStorePort> = Arc::new(BlobStore::new(dir.path().join("blobs"))?);
        let store = HistoryStore::open(&dir.path().join("history.db"), blobs)?;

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

        // update_text_record duplicate merge commits UPDATE + tombstone in a single transaction,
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
