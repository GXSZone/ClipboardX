//! Top-pin slot compaction, favorite toggling, custom collection group CRUD,
//! retention policy eviction, expired OTP cleanup, multi-table reference-counted blob GC,
//! and SQLite space reclamation.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use cbx_domain::{
    ClipItemId, ClipLifecycleState, Group, GroupId, MAX_GROUP_NAME_CHARS, PinMoveDirection,
    StorageError, SyncOpKind, UuidV7,
};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;

use crate::history_formats::append_sync_oplog_tx;
use crate::history_queries::collect_mapped_rows;
use crate::history_repo::{
    ClipRepo, HistoryStore, RetentionRepo, TaxonomyRepo, current_unix_ms, tombstone_item_tx,
};
use crate::history_sync::{SyncGroupOp, append_group_sync_op_tx};

pub(crate) const GC_BLOB_REFERENCED_EXISTS_SQL: &str = "
    SELECT EXISTS(SELECT 1 FROM clip_items WHERE thumb_ref = ?1 AND thumb_ref IS NOT NULL)
        OR EXISTS(SELECT 1 FROM item_formats WHERE blob_hash = ?1 AND blob_hash IS NOT NULL)
";

pub(crate) const UNPROTECTED_ACTIVE_CLAUSE: &str = "
    lifecycle_state = 'active'
    AND is_pinned = 0
    AND pin_order IS NULL
    AND group_id IS NULL
    AND NOT EXISTS (SELECT 1 FROM item_tags WHERE item_id = clip_items.id)
";

/// Validates and trims a custom group name, rejecting empty strings, control characters,
/// and overly long names.
pub fn validate_group_name(raw: &str) -> Result<&str, StorageError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(StorageError::database(
            "group name cannot be empty".to_owned(),
        ));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(StorageError::database(
            "group name cannot contain control characters".to_owned(),
        ));
    }
    if trimmed.chars().count() > MAX_GROUP_NAME_CHARS {
        return Err(StorageError::database(format!(
            "group name cannot exceed {MAX_GROUP_NAME_CHARS} characters"
        )));
    }
    Ok(trimmed)
}

impl HistoryStore {
    /// Asks SQLite to release non-essential page cache memory during idle standby.
    pub fn shrink_memory(&self) {
        if let Ok(conn) = self.lock_conn() {
            crate::fault_log::sql(
                conn.execute_batch("PRAGMA shrink_memory;"),
                "history shrink_memory",
            );
        }
    }

    /// Flushes committed WAL frames back to `history.db` without blocking active readers.
    /// Intended for graceful shutdown / exit persistence.
    pub fn checkpoint_wal_passive(&self) {
        if let Ok(conn) = self.lock_conn() {
            crate::fault_log::sql(
                conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);"),
                "history wal_checkpoint(PASSIVE)",
            );
        }
    }

    /// Reclaims freed SQLite pages, checkpoints and truncates the WAL journal while surfacing
    /// whether an active reader blocked truncation (`busy != 0`), and shrinks SQLite heap memory.
    pub fn reclaim_disk_space(&self) -> Result<cbx_domain::DiskReclaimOutcome, StorageError> {
        let conn = self.lock_conn()?;
        conn.execute_batch("PRAGMA incremental_vacuum;")
            .map_err(|err| StorageError::database(format!("incremental_vacuum failed: {err}")))?;
        let (busy, log_frames, checkpointed_frames): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(|err| {
                StorageError::database(format!("wal_checkpoint(TRUNCATE) failed: {err}"))
            })?;
        conn.execute_batch("PRAGMA shrink_memory;")
            .map_err(|err| StorageError::database(format!("shrink_memory failed: {err}")))?;
        let outcome = cbx_domain::DiskReclaimOutcome {
            wal_checkpoint_busy: busy != 0,
            wal_log_frames: u64::try_from(log_frames.max(0)).unwrap_or(0),
            wal_checkpointed_frames: u64::try_from(checkpointed_frames.max(0)).unwrap_or(0),
        };
        if outcome.wal_checkpoint_busy {
            tracing::warn!(
                wal_log_frames = outcome.wal_log_frames,
                wal_checkpointed_frames = outcome.wal_checkpointed_frames,
                "SQLite WAL truncation blocked by active reader transaction"
            );
        }
        Ok(outcome)
    }

    pub(crate) fn tombstone_targets_tx(
        &self,
        tx: &Transaction<'_>,
        targets: &[(i64, String)],
        now_ms: i64,
    ) -> Result<BTreeSet<String>, StorageError> {
        let mut blobs = BTreeSet::new();
        for (id, cur_uuid) in targets {
            let sync_uuid = ensure_uuid(cur_uuid.clone(), now_ms);
            let hlc = self.next_hlc_sortable(now_ms);
            for h in tombstone_item_tx(tx, *id, &sync_uuid, &hlc, now_ms)? {
                blobs.insert(h);
            }
        }
        Ok(blobs)
    }

    pub(crate) fn gc_blob_if_unreferenced(&self, hash: &str) -> Result<(), StorageError> {
        self.gc_blobs_if_unreferenced([hash])
    }

    /// Checks candidate CAS blob hashes against partial covering indexes inside a single connection
    /// lock, releases the SQLite mutex immediately, and removes unreferenced `.blob` files on disk.
    pub(crate) fn gc_blobs_if_unreferenced<I, S>(&self, hashes: I) -> Result<(), StorageError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let candidates: Vec<String> = hashes
            .into_iter()
            .map(|h| h.as_ref().to_owned())
            .filter(|h| !h.is_empty())
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }

        // Hold the connection lock across reference checks and blob removal so a concurrent
        // upsert on the same HistoryStore cannot re-reference a hash between check and unlink.
        let conn = self.lock_conn()?;
        // Serialize against blob staging in other processes (the app vs a `--sync-webdav-once` run): writers
        // publish a pending marker under this cross-process lease before writing the blob, so a
        // blob that is on disk but not yet referenced by a committed row is never reclaimed.
        let _lifecycle_lease = self.blobs().lock_blob_lifecycle()?;
        let mut stmt = conn
            .prepare_cached(GC_BLOB_REFERENCED_EXISTS_SQL)
            .map_err(|err| StorageError::database(format!("gc ref prepare failed: {err}")))?;
        let mut dead = Vec::with_capacity(candidates.len());
        for hash in candidates {
            let referenced: bool = stmt
                .query_row(params![hash.as_str()], |r| r.get(0))
                .map_err(|err| StorageError::database(format!("gc ref check failed: {err}")))?;
            if referenced {
                // The staging writer committed its reference; clear its pending marker lazily.
                self.blobs()
                    .mark_blobs_committed(std::slice::from_ref(&hash));
            } else if !self.blobs().is_blob_pending(&hash) {
                dead.push(hash);
            }
        }
        drop(stmt);

        for hash in dead {
            self.blobs().remove_if_exists(&hash)?;
        }
        drop(conn);
        Ok(())
    }
}

impl ClipRepo<'_> {
    /// Toggles the favorite (`is_pinned`) status of an active item, updating `hlc_clock` and
    /// appending a `Metadata` synchronization oplog entry in the same transaction.
    pub fn toggle_favorite(&self, id: ClipItemId) -> Result<bool, StorageError> {
        let now_ms = current_unix_ms();
        let hlc = self.next_hlc_sortable(now_ms);
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("toggle_pin tx failed: {err}")))?;

        let row: Option<(String, i64)> = tx
            .query_row(
                "SELECT COALESCE(sync_uuid, ''), is_pinned
                 FROM clip_items
                 WHERE id = ?1 AND lifecycle_state = 'active'",
                params![id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|err| StorageError::database(format!("toggle_pin lookup failed: {err}")))?;

        let Some((cur_uuid, cur_pinned)) = row else {
            return Err(StorageError::not_found(id.to_string()));
        };
        let sync_uuid = ensure_uuid(cur_uuid, now_ms);
        let next_pinned = i64::from(cur_pinned == 0);

        tx.execute(
            "UPDATE clip_items SET is_pinned = ?1, sync_uuid = ?2, hlc_clock = ?3 WHERE id = ?4",
            params![next_pinned, sync_uuid, hlc, id.0],
        )
        .map_err(|err| StorageError::database(format!("toggle_pin failed: {err}")))?;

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
            .map_err(|err| StorageError::database(format!("toggle_pin commit failed: {err}")))?;
        Ok(next_pinned != 0)
    }

    /// Appends an active item to the independent top-pin list, preserving any existing slot.
    pub fn pin_item(&self, id: ClipItemId) -> Result<i64, StorageError> {
        self.edit_pin(id, PinEdit::Append)?
            .ok_or_else(|| StorageError::not_found(id.to_string()))
    }

    /// Removes a top pin and closes its slot. Returns whether the item was pinned.
    pub fn unpin_item(&self, id: ClipItemId) -> Result<bool, StorageError> {
        Ok(self.edit_pin(id, PinEdit::Remove)?.is_some())
    }

    pub fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, StorageError> {
        self.edit_pin(id, PinEdit::Relative(direction))
    }

    /// Moves a pinned item to a zero-based index, clamped to the last available slot.
    pub fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, StorageError> {
        self.edit_pin(id, PinEdit::At(target_index))
    }

    fn edit_pin(&self, id: ClipItemId, edit: PinEdit) -> Result<Option<i64>, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("edit pin tx: {err}")))?;
        let row: Option<(String, Option<i64>)> = tx
            .query_row(
                "SELECT COALESCE(sync_uuid, ''), pin_order FROM clip_items
                 WHERE id = ?1 AND lifecycle_state = 'active'",
                [id.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|err| StorageError::database(format!("edit pin lookup: {err}")))?;
        let Some((uuid, old)) = row else {
            return Ok(None);
        };
        let requested = match (edit, old) {
            (PinEdit::Append, None) => Some(i64::MAX),
            (PinEdit::Append, _) | (_, None) => return Ok(old),
            (PinEdit::Remove, _) => None,
            (PinEdit::Relative(direction), Some(slot)) => Some(match direction {
                PinMoveDirection::Up => slot.saturating_sub(1),
                PinMoveDirection::Down => slot.saturating_add(1),
                PinMoveDirection::Top => 1,
            }),
            (PinEdit::At(index), _) => {
                Some(i64::try_from(index).unwrap_or(i64::MAX).saturating_add(1))
            }
        };
        let next = shift_pin_neighbors(&tx, old, requested)?;
        if next == old {
            return Ok(old);
        }
        let now_ms = current_unix_ms();
        let sync_uuid = ensure_uuid(uuid, now_ms);
        let hlc = self.next_hlc_sortable(now_ms);
        tx.execute(
            "UPDATE clip_items SET pin_order = ?1, sync_uuid = ?2, hlc_clock = ?3 WHERE id = ?4",
            params![next, sync_uuid, hlc, id.0],
        )
        .map_err(|err| StorageError::database(format!("edit pin update: {err}")))?;
        let payload = json!({ "field": "pin_order", "value": next }).to_string();
        append_sync_oplog_tx(
            &tx,
            &sync_uuid,
            SyncOpKind::Metadata,
            &hlc,
            &payload,
            now_ms,
        )?;
        tx.commit()
            .map_err(|err| StorageError::database(format!("edit pin commit: {err}")))?;
        Ok(next.or(old))
    }

    /// Returns all active top pins in slot order without acquiring a write lock.
    pub fn list_pinned_ids(&self) -> Result<Vec<ClipItemId>, StorageError> {
        let conn = self.lock_conn()?;
        collect_mapped_rows(
            &conn,
            "SELECT id FROM clip_items
             WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL
             ORDER BY pin_order, id",
            [],
            "load pinned ids",
            0,
            |r| r.get(0).map(ClipItemId),
        )
    }
}

impl TaxonomyRepo<'_> {
    /// Lists all user-defined groups.
    pub fn list_groups(&self) -> Result<Vec<Group>, StorageError> {
        let conn = self.lock_conn()?;
        collect_mapped_rows(
            &conn,
            "SELECT id, name, color, sort_order, created_at FROM groups ORDER BY sort_order ASC, id ASC",
            [],
            "list_groups",
            0,
            |row| {
                Ok(Group {
                    id: GroupId(row.get(0)?),
                    name: row.get(1)?,
                    color: row.get(2)?,
                    sort_order: row.get(3)?,
                    created_at_ms: row.get(4)?,
                })
            },
        )
    }

    /// Creates a new custom group (or returns the existing group ID with the same name) and
    /// appends a causal group-creation oplog event when a new group is inserted.
    pub fn create_group(&self, name: &str, now_ms: i64) -> Result<GroupId, StorageError> {
        let trimmed = validate_group_name(name)?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("create_group tx: {err}")))?;
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO groups (name, created_at) VALUES (?1, ?2)",
                params![trimmed, now_ms],
            )
            .map_err(|err| StorageError::database(format!("create_group failed: {err}")))?;

        let id: i64 = tx
            .query_row(
                "SELECT id FROM groups WHERE name = ?1",
                params![trimmed],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::database(format!("lookup group failed: {err}")))?;

        if inserted > 0 {
            let hlc = self.next_hlc_sortable(now_ms);
            record_group_clock_tx(&tx, trimmed, &hlc, false)?;
            append_group_sync_op_tx(
                &tx,
                &hlc,
                &SyncGroupOp::Create {
                    name: trimmed.to_owned(),
                },
                now_ms,
            )?;
        }

        tx.commit()
            .map_err(|err| StorageError::database(format!("create_group commit: {err}")))?;
        Ok(GroupId(id))
    }

    /// Renames an existing custom group atomically, returning [`StorageError::NotFound`] if the
    /// group does not exist or [`StorageError::Conflict`] if another group already owns `new_name`.
    /// Active clips assigned to this group emit `Metadata` oplog entries so E2EE sync converges.
    pub fn rename_group(&self, id: GroupId, new_name: &str) -> Result<String, StorageError> {
        let trimmed = validate_group_name(new_name)?;
        let now_ms = current_unix_ms();
        let payload = json!({ "field": "group_name", "value": trimmed }).to_string();

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("rename_group tx: {err}")))?;

        let current_name: Option<String> = tx
            .query_row(
                "SELECT name FROM groups WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| StorageError::database(format!("rename_group lookup: {err}")))?;
        let Some(current_name) = current_name else {
            return Err(StorageError::not_found(format!("group {}", id.0)));
        };

        if current_name == trimmed {
            return Ok(current_name);
        }

        let conflicting: Option<i64> = tx
            .query_row(
                "SELECT id FROM groups WHERE name = ?1 AND id != ?2",
                params![trimmed, id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| StorageError::database(format!("rename_group conflict check: {err}")))?;
        if conflicting.is_some() {
            return Err(StorageError::conflict(format!(
                "group name '{trimmed}' already exists"
            )));
        }

        tx.execute(
            "UPDATE groups SET name = ?1 WHERE id = ?2",
            params![trimmed, id.0],
        )
        .map_err(|err| StorageError::database(format!("rename_group update: {err}")))?;

        let affected: Vec<(i64, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, COALESCE(sync_uuid, '')
                     FROM clip_items
                     WHERE group_id = ?1 AND lifecycle_state = 'active'",
                )
                .map_err(|err| {
                    StorageError::database(format!("rename_group members prepare: {err}"))
                })?;
            let rows = stmt
                .query_map(params![id.0], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|err| {
                    StorageError::database(format!("rename_group members query: {err}"))
                })?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row.map_err(|err| StorageError::database(err.to_string()))?);
            }
            list
        };

        if !affected.is_empty() {
            let mut upd = tx
                .prepare("UPDATE clip_items SET sync_uuid = ?1, hlc_clock = ?2 WHERE id = ?3")
                .map_err(|err| {
                    StorageError::database(format!("rename_group sync stamp prepare: {err}"))
                })?;
            for (item_id, cur_uuid) in affected {
                let sync_uuid = ensure_uuid(cur_uuid, now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                upd.execute(params![sync_uuid, hlc, item_id])
                    .map_err(|err| {
                        StorageError::database(format!("rename_group sync stamp update: {err}"))
                    })?;
                append_sync_oplog_tx(
                    &tx,
                    &sync_uuid,
                    SyncOpKind::Metadata,
                    &hlc,
                    &payload,
                    now_ms,
                )?;
            }
        }

        let group_hlc = self.next_hlc_sortable(now_ms);
        record_group_clock_tx(&tx, &current_name, &group_hlc, true)?;
        record_group_clock_tx(&tx, trimmed, &group_hlc, false)?;
        append_group_sync_op_tx(
            &tx,
            &group_hlc,
            &SyncGroupOp::Rename {
                from_name: current_name,
                to_name: trimmed.to_owned(),
            },
            now_ms,
        )?;

        tx.commit()
            .map_err(|err| StorageError::database(format!("rename_group commit: {err}")))?;
        Ok(trimmed.to_owned())
    }

    /// Assigns (or clears when `None`) the custom group for an active history item and appends
    /// a `Metadata` synchronization oplog entry in the same transaction.
    pub fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), StorageError> {
        if self.assign_group_batch(&[item_id], group_id)? == 0 {
            return Err(StorageError::not_found(item_id.to_string()));
        }
        Ok(())
    }

    /// Assigns `group_id` to multiple active clip items inside a single `IMMEDIATE` transaction,
    /// deduplicating input IDs and recording `Metadata` synchronization oplog entries atomically.
    pub fn assign_group_batch(
        &self,
        ids: &[ClipItemId],
        group_id: Option<GroupId>,
    ) -> Result<usize, StorageError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now_ms = current_unix_ms();
        let raw_gid = group_id.map(|g| g.0);
        let payload = json!({ "field": "group_id", "value": raw_gid }).to_string();
        let mut seen = BTreeSet::new();
        let mut updated = 0usize;

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("assign_group_batch tx: {err}")))?;
        {
            let mut lookup_stmt = tx
                .prepare_cached(
                    "SELECT COALESCE(sync_uuid, '')
                     FROM clip_items
                     WHERE id = ?1 AND lifecycle_state = 'active'",
                )
                .map_err(|err| {
                    StorageError::database(format!("assign_group_batch prepare lookup: {err}"))
                })?;
            let mut update_stmt = tx
                .prepare_cached(
                    "UPDATE clip_items SET group_id = ?1, sync_uuid = ?2, hlc_clock = ?3 WHERE id = ?4",
                )
                .map_err(|err| {
                    StorageError::database(format!("assign_group_batch prepare update: {err}"))
                })?;

            for &item_id in ids {
                if !seen.insert(item_id.0) {
                    continue;
                }
                let cur_uuid: Option<String> = lookup_stmt
                    .query_row(params![item_id.0], |r| r.get(0))
                    .optional()
                    .map_err(|err| {
                        StorageError::database(format!("assign_group_batch lookup: {err}"))
                    })?;
                let Some(cur_uuid) = cur_uuid else {
                    continue;
                };
                let sync_uuid = ensure_uuid(cur_uuid, now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                update_stmt
                    .execute(params![raw_gid, sync_uuid, hlc, item_id.0])
                    .map_err(|err| {
                        StorageError::database(format!("assign_group_batch update: {err}"))
                    })?;
                append_sync_oplog_tx(
                    &tx,
                    &sync_uuid,
                    SyncOpKind::Metadata,
                    &hlc,
                    &payload,
                    now_ms,
                )?;
                updated += 1;
            }
        }
        tx.commit()
            .map_err(|err| StorageError::database(format!("assign_group_batch commit: {err}")))?;
        Ok(updated)
    }
}

/// Authoritative outcome of a checked single-item deletion transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckedDeleteResult {
    Deleted {
        was_top_pinned: bool,
    },
    NotFound,
    VersionConflict {
        expected_updated_at_ms: i64,
        actual_updated_at_ms: i64,
    },
}

impl ClipRepo<'_> {
    /// Atomically verifies existence and optional optimistic `updated_at` version inside a single
    /// `IMMEDIATE` transaction before tombstoning `id`, compacting pin order, and recording one
    /// `SyncOpKind::Tombstone` oplog entry. Unreferenced CAS blobs are reclaimed strictly after
    /// SQLite commit.
    pub fn delete_item_checked(
        &self,
        id: ClipItemId,
        expected_updated_at_ms: Option<i64>,
    ) -> Result<CheckedDeleteResult, StorageError> {
        let now_ms = current_unix_ms();
        let (orphaned, result) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::database(format!("delete_item_checked tx: {err}")))?;
            let existing: Option<(String, Option<i64>, String, i64)> = {
                let mut stmt = tx
                    .prepare_cached(
                        "SELECT COALESCE(sync_uuid, ''), pin_order, lifecycle_state, updated_at
                         FROM clip_items
                         WHERE id = ?1",
                    )
                    .map_err(|err| {
                        StorageError::database(format!("delete_item_checked prepare: {err}"))
                    })?;
                stmt.query_row(params![id.0], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .optional()
                .map_err(|err| {
                    StorageError::database(format!("delete_item_checked lookup: {err}"))
                })?
            };

            let Some((cur_uuid, pin_order, lifecycle_raw, actual_updated_at)) = existing else {
                return Ok(CheckedDeleteResult::NotFound);
            };
            if ClipLifecycleState::parse(&lifecycle_raw) == ClipLifecycleState::Tombstone {
                return Ok(CheckedDeleteResult::NotFound);
            }
            if let Some(expected) = expected_updated_at_ms
                && actual_updated_at != expected
            {
                return Ok(CheckedDeleteResult::VersionConflict {
                    expected_updated_at_ms: expected,
                    actual_updated_at_ms: actual_updated_at,
                });
            }

            let sync_uuid = ensure_uuid(cur_uuid, now_ms);
            let hlc = self.next_hlc_sortable(now_ms);
            let mut blobs = BTreeSet::new();
            for hash in tombstone_item_tx(&tx, id.0, &sync_uuid, &hlc, now_ms)? {
                blobs.insert(hash);
            }
            let was_top_pinned = pin_order.is_some();
            if was_top_pinned {
                compact_pin_orders(&tx)?;
            }
            tx.commit().map_err(|err| {
                StorageError::database(format!("delete_item_checked commit: {err}"))
            })?;
            (blobs, CheckedDeleteResult::Deleted { was_top_pinned })
        };

        self.gc_blobs_if_unreferenced(orphaned)?;
        Ok(result)
    }

    /// Tombstones a batch of clip items inside a single atomic `IMMEDIATE` transaction, compacting
    /// remaining top-pin slots once at the end when needed and performing indexed batch blob GC
    /// outside the database lock.
    pub fn delete_items_batch(&self, ids: &[ClipItemId]) -> Result<usize, StorageError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now_ms = current_unix_ms();
        let (orphaned, deleted) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::database(format!("delete_items_batch tx: {err}")))?;
            let mut seen = BTreeSet::new();
            let mut blobs = BTreeSet::new();
            let mut any_top_pinned = false;
            let mut count = 0usize;

            for &item_id in ids {
                if !seen.insert(item_id.0) {
                    continue;
                }
                let existing: Option<(String, Option<i64>, String)> = {
                    let mut stmt = tx
                        .prepare_cached(
                            "SELECT COALESCE(sync_uuid, ''), pin_order, lifecycle_state
                             FROM clip_items
                             WHERE id = ?1",
                        )
                        .map_err(|err| {
                            StorageError::database(format!("delete_items_batch prepare: {err}"))
                        })?;
                    stmt.query_row(params![item_id.0], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .optional()
                    .map_err(|err| {
                        StorageError::database(format!("delete_items_batch lookup: {err}"))
                    })?
                };
                let Some((cur_uuid, pin_order, lifecycle_raw)) = existing else {
                    continue;
                };
                if ClipLifecycleState::parse(&lifecycle_raw) == ClipLifecycleState::Tombstone {
                    continue;
                }
                let sync_uuid = ensure_uuid(cur_uuid, now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                for hash in tombstone_item_tx(&tx, item_id.0, &sync_uuid, &hlc, now_ms)? {
                    blobs.insert(hash);
                }
                any_top_pinned |= pin_order.is_some();
                count += 1;
            }

            if any_top_pinned {
                compact_pin_orders(&tx)?;
            }

            tx.commit().map_err(|err| {
                StorageError::database(format!("delete_items_batch commit: {err}"))
            })?;
            (blobs, count)
        };

        self.gc_blobs_if_unreferenced(orphaned)?;
        Ok(deleted)
    }
}

impl TaxonomyRepo<'_> {
    /// Deletes a user group inside an atomic `IMMEDIATE` transaction (items remain in history
    /// with `group_id = NULL`) and emits `Metadata` oplog entries for affected active clips so
    /// E2EE sync propagates the ungrouping.
    pub fn delete_group(&self, id: GroupId) -> Result<(), StorageError> {
        let now_ms = current_unix_ms();
        let payload = json!({ "field": "group_id", "value": serde_json::Value::Null }).to_string();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("delete_group tx: {err}")))?;

        let affected: Vec<(i64, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, COALESCE(sync_uuid, '')
                     FROM clip_items
                     WHERE group_id = ?1 AND lifecycle_state = 'active'",
                )
                .map_err(|err| {
                    StorageError::database(format!("delete_group members prepare: {err}"))
                })?;
            let rows = stmt
                .query_map(params![id.0], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|err| {
                    StorageError::database(format!("delete_group members query: {err}"))
                })?;
            let mut list = Vec::new();
            for row in rows {
                list.push(row.map_err(|err| StorageError::database(err.to_string()))?);
            }
            list
        };

        let deleted_name: Option<String> = tx
            .query_row(
                "SELECT name FROM groups WHERE id = ?1",
                params![id.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(|err| StorageError::database(format!("delete_group lookup: {err}")))?;

        tx.execute("DELETE FROM groups WHERE id = ?1", params![id.0])
            .map_err(|err| StorageError::database(format!("delete_group failed: {err}")))?;

        if !affected.is_empty() {
            let mut upd = tx
                .prepare("UPDATE clip_items SET sync_uuid = ?1, hlc_clock = ?2 WHERE id = ?3")
                .map_err(|err| {
                    StorageError::database(format!("delete_group sync stamp prepare: {err}"))
                })?;
            for (item_id, cur_uuid) in affected {
                let sync_uuid = ensure_uuid(cur_uuid, now_ms);
                let hlc = self.next_hlc_sortable(now_ms);
                upd.execute(params![sync_uuid, hlc, item_id])
                    .map_err(|err| {
                        StorageError::database(format!("delete_group sync stamp update: {err}"))
                    })?;
                append_sync_oplog_tx(
                    &tx,
                    &sync_uuid,
                    SyncOpKind::Metadata,
                    &hlc,
                    &payload,
                    now_ms,
                )?;
            }
        }

        if let Some(name) = deleted_name {
            let group_hlc = self.next_hlc_sortable(now_ms);
            record_group_clock_tx(&tx, &name, &group_hlc, true)?;
            append_group_sync_op_tx(&tx, &group_hlc, &SyncGroupOp::Delete { name }, now_ms)?;
        }

        tx.commit()
            .map_err(|err| StorageError::database(format!("delete_group commit: {err}")))?;
        Ok(())
    }
}

/// Records the latest causal HLC watermark and deletion flag for `group_name` so out-of-order
/// remote group create/delete/rename operations converge deterministically under LWW semantics.
pub(crate) fn record_group_clock_tx(
    tx: &Transaction<'_>,
    group_name: &str,
    hlc: &str,
    is_deleted: bool,
) -> Result<(), StorageError> {
    tx.execute(
        "INSERT INTO sync_group_clocks (group_name, last_hlc, is_deleted)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(group_name) DO UPDATE
         SET last_hlc = excluded.last_hlc,
             is_deleted = excluded.is_deleted
         WHERE excluded.last_hlc > sync_group_clocks.last_hlc",
        params![group_name, hlc, i64::from(is_deleted)],
    )
    .map_err(|err| StorageError::database(format!("record sync_group_clocks failed: {err}")))?;
    Ok(())
}

/// Returns `true` when `remote_hlc` is strictly newer than the last recorded HLC for `group_name`.
pub(crate) fn group_clock_allows_tx(
    tx: &Transaction<'_>,
    group_name: &str,
    remote_hlc: &str,
) -> Result<bool, StorageError> {
    let existing_hlc: Option<String> = tx
        .query_row(
            "SELECT last_hlc FROM sync_group_clocks WHERE group_name = ?1",
            params![group_name],
            |r| r.get(0),
        )
        .optional()
        .map_err(|err| StorageError::database(format!("query sync_group_clocks failed: {err}")))?;
    Ok(existing_hlc
        .as_deref()
        .is_none_or(|local_hlc| remote_hlc > local_hlc))
}

impl RetentionRepo<'_> {
    /// Tombstones all unprotected active history items (non-favorited, non-top-pinned, ungrouped,
    /// and untagged) atomically inside a single transaction, records `Tombstone` oplog rows,
    /// garbage-collects unreferenced `.blob` files, and reclaims freed SQLite disk space.
    pub fn clear_unprotected(&self) -> Result<usize, StorageError> {
        let now_ms = current_unix_ms();
        let (orphaned, deleted) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::database(format!("clear_unpinned tx: {err}")))?;
            let targets: Vec<(i64, String)> = {
                let sql = format!(
                    "SELECT id, COALESCE(sync_uuid, '')
                     FROM clip_items
                     WHERE {UNPROTECTED_ACTIVE_CLAUSE}"
                );
                let mut stmt = tx.prepare(&sql).map_err(|err| {
                    StorageError::database(format!("clear_unpinned prepare: {err}"))
                })?;
                let rows = stmt
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                    .map_err(|err| {
                        StorageError::database(format!("clear_unpinned query: {err}"))
                    })?;
                let mut list = Vec::new();
                for row in rows {
                    list.push(row.map_err(|err| StorageError::database(err.to_string()))?);
                }
                list
            };

            let blobs = self.0.tombstone_targets_tx(&tx, &targets, now_ms)?;
            let count = targets.len();
            tx.commit()
                .map_err(|err| StorageError::database(format!("clear_unpinned commit: {err}")))?;
            (blobs, count)
        };

        self.gc_blobs_if_unreferenced(orphaned)?;
        if deleted > 0 {
            crate::fault_log::reclaim(self.0.reclaim_disk_space(), "clear_unpinned");
        }
        Ok(deleted)
    }

    /// Tombstones expired OTP/verification code entries older than `cutoff_updated_ms`
    /// while preserving favorited, top-pinned, grouped, and tagged entries.
    pub fn purge_expired_otp(&self, cutoff_updated_ms: i64) -> Result<usize, StorageError> {
        let now_ms = current_unix_ms().max(cutoff_updated_ms);
        let (candidates, orphaned) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::database(format!("purge_otp tx: {err}")))?;
            let sql = format!(
                "SELECT id, COALESCE(sync_uuid, ''), meta_json
                 FROM clip_items
                 WHERE {UNPROTECTED_ACTIVE_CLAUSE}
                   AND updated_at <= ?1
                   AND meta_json LIKE '%\"is_otp\":true%'"
            );
            let mut candidates = Vec::new();
            {
                let mut stmt = tx
                    .prepare(&sql)
                    .map_err(|err| StorageError::database(format!("purge_otp prepare: {err}")))?;
                let rows = stmt
                    .query_map(params![cutoff_updated_ms], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                        ))
                    })
                    .map_err(|err| StorageError::database(format!("purge_otp query: {err}")))?;
                for row in rows {
                    let (id, uuid, meta) =
                        row.map_err(|err| StorageError::database(err.to_string()))?;
                    let is_otp = serde_json::from_str::<serde_json::Value>(&meta)
                        .ok()
                        .and_then(|v| v["is_otp"].as_bool())
                        .unwrap_or(false);
                    if is_otp {
                        candidates.push((id, uuid));
                    }
                }
            }
            if candidates.is_empty() {
                return Ok(0);
            }
            let blobs = self.0.tombstone_targets_tx(&tx, &candidates, now_ms)?;
            tx.commit()
                .map_err(|err| StorageError::database(format!("purge_otp commit: {err}")))?;
            (candidates, blobs)
        };

        let deleted = candidates.len();
        self.gc_blobs_if_unreferenced(orphaned)?;
        crate::fault_log::reclaim(self.0.reclaim_disk_space(), "purge_otp");
        Ok(deleted)
    }
}

impl RetentionRepo<'_> {
    /// Scans `blobs_dir` for crash-orphaned `.blob` files whose modification timestamp is older
    /// than `min_age` (default 10 minutes in background maintenance) and that are not referenced by
    /// any active or pending-eviction row in `clip_items` or `item_formats`.
    pub fn sweep_orphan_blobs(
        &self,
        blobs_dir: &Path,
        min_age: Duration,
    ) -> Result<usize, StorageError> {
        if !blobs_dir.is_dir() {
            return Ok(0);
        }
        let now = SystemTime::now();
        let mut stale_disk_blobs = Vec::new();
        let Ok(shards) = fs::read_dir(blobs_dir) else {
            return Ok(0);
        };
        for shard in shards.flatten() {
            let shard_path = shard.path();
            if !shard_path.is_dir() {
                continue;
            }
            let Ok(entries) = fs::read_dir(&shard_path) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("blob") {
                    continue;
                }
                let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if stem.len() != 64 || !stem.bytes().all(|b| b.is_ascii_hexdigit()) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let age = meta
                    .modified()
                    .ok()
                    .and_then(|mtime| now.duration_since(mtime).ok())
                    .unwrap_or(Duration::ZERO);
                if age < min_age {
                    continue;
                }
                stale_disk_blobs.push((stem.to_ascii_lowercase(), path));
            }
        }
        if stale_disk_blobs.is_empty() {
            return Ok(0);
        }

        // Keep the connection lock held across reference re-check and unlink so a concurrent
        // upsert through the same HistoryStore cannot reuse a blob between check and removal.
        let conn = self.lock_conn()?;
        let mut live_refs = HashSet::new();
        for sql in [
            "SELECT thumb_ref FROM clip_items WHERE thumb_ref IS NOT NULL",
            "SELECT blob_hash FROM item_formats WHERE blob_hash IS NOT NULL",
        ] {
            let mut stmt = conn.prepare(sql).map_err(|err| {
                StorageError::database(format!("sweep_orphan_blobs prepare: {err}"))
            })?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|err| {
                    StorageError::database(format!("sweep_orphan_blobs query: {err}"))
                })?;
            for row in rows {
                let hash = row.map_err(|err| StorageError::database(err.to_string()))?;
                live_refs.insert(hash.to_ascii_lowercase());
            }
        }

        let _lifecycle_lease = self.0.blobs().lock_blob_lifecycle()?;
        let mut removed = 0usize;
        for (hash, path) in stale_disk_blobs {
            if live_refs.contains(&hash) {
                // Committed reference exists; pending marker (if any) is no longer needed.
                self.0
                    .blobs()
                    .mark_blobs_committed(std::slice::from_ref(&hash));
                continue;
            }
            // Skip blobs that another process/thread staged but has not committed yet.
            if self.0.blobs().is_blob_pending(&hash) {
                continue;
            }
            if fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        drop(conn);
        Ok(removed)
    }
}

fn ensure_uuid(cur: String, now_ms: i64) -> String {
    if cur.is_empty() {
        UuidV7::generate(now_ms).to_string()
    } else {
        cur
    }
}

enum PinEdit {
    Append,
    Remove,
    Relative(PinMoveDirection),
    At(usize),
}

/// The caller writes the returned slot in the same transaction. Only intervening rows
/// change rank, so replacing the old slot with the new one preserves the permutation 1..=N.
pub(crate) fn shift_pin_neighbors(
    tx: &Transaction<'_>,
    old: Option<i64>,
    requested: Option<i64>,
) -> Result<Option<i64>, StorageError> {
    if old == requested {
        return Ok(old);
    }
    let next = if let Some(slot) = requested {
        let last: i64 = tx
            .query_row(
                "SELECT COALESCE(MAX(pin_order), 0) FROM clip_items
                 WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|err| StorageError::database(format!("last pin slot: {err}")))?;
        let upper = last.saturating_add(i64::from(old.is_none())).max(1);
        let target = slot.clamp(1, upper);
        if target > last {
            return Ok(Some(target));
        }
        Some(target)
    } else {
        None
    };
    let (lo, hi, delta) = match (old, next) {
        (None, Some(to)) => (to, i64::MAX, 1),
        (Some(from), None) => (from.saturating_add(1), i64::MAX, -1),
        (Some(from), Some(to)) if from < to => (from + 1, to, -1),
        (Some(from), Some(to)) if from > to => (to, from - 1, 1),
        _ => return Ok(next),
    };
    tx.execute(
        "UPDATE clip_items SET pin_order = pin_order + ?3
         WHERE lifecycle_state = 'active' AND pin_order BETWEEN ?1 AND ?2",
        params![lo, hi, delta],
    )
    .map_err(|err| StorageError::database(format!("shift pin slots: {err}")))?;
    Ok(next)
}

/// Repair legacy gaps and ties or close multiple deleted slots in one ordered pass.
pub(crate) fn compact_pin_orders(conn: &Connection) -> Result<(), StorageError> {
    conn.execute(
        "WITH ranks AS (
             SELECT id, ROW_NUMBER() OVER (ORDER BY pin_order, id) AS slot
             FROM clip_items
             WHERE lifecycle_state = 'active' AND pin_order IS NOT NULL
         )
         UPDATE clip_items SET pin_order = ranks.slot FROM ranks
         WHERE clip_items.id = ranks.id AND clip_items.pin_order != ranks.slot",
        [],
    )
    .map_err(|err| StorageError::database(format!("compact pin slots: {err}")))?;
    Ok(())
}

#[cfg(test)]
#[path = "history_maintenance_tests.rs"]
mod tests;
