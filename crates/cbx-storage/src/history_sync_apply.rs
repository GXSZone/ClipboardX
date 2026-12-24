//! Echo-free causal HLC Last-Write-Wins remote synchronization replay for [`HistoryStore`],
//! enforcing strict tombstone anti-resurrection and atomic orphaned CAS blob garbage collection.

use cbx_domain::NewFormatRecord;
use std::collections::BTreeSet;

use cbx_domain::{
    CANONICAL_MIME_IMAGE_PNG, CANONICAL_MIME_TEXT_PLAIN, CANONICAL_MIME_URI_LIST, ClipKind,
    ClipLifecycleState, HlcTimestamp, StorageError, SyncOpKind,
};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::json;

use crate::history_eviction_pool::{normalize_tag_input, resolve_or_insert_tag_tx};
use crate::history_formats::{
    append_sync_oplog_tx, collect_item_format_blob_hashes_tx, merge_missing_item_formats_tx,
    replace_item_formats_tx,
};
use crate::history_maintenance::{shift_pin_neighbors, validate_group_name};
use crate::history_repo::SyncOplogRepo;
use crate::history_sync::{
    SyncBatchEvent, SyncClipEnvelope, SyncGroupOp, sanitize_meta_json_for_sync,
};

struct LocalMatchRow {
    id: i64,
    sync_uuid: String,
    content_hash: String,
    lifecycle: ClipLifecycleState,
    hlc_clock: String,
    pin_order: Option<i64>,
    ocr_text: String,
    meta_json: String,
}

fn collect_materialized_blob_hashes(materialized: &MaterializedRemoteClip) -> Vec<String> {
    let mut hashes = Vec::new();
    if let Some(hash) = materialized.thumb_ref.as_deref() {
        hashes.push(hash.to_owned());
    }
    for fmt in &materialized.formats {
        if let Some(hash) = fmt.blob_hash.as_deref() {
            hashes.push(hash.to_owned());
        }
    }
    hashes
}
struct MaterializedRemoteClip {
    thumb_ref: Option<String>,
    byte_size: u64,
    formats: Vec<NewFormatRecord>,
}

/// Shared identifiers for applying one remote clip envelope inside a transaction.
struct RemoteClipApplyCtx<'a> {
    sync_uuid: &'a str,
    canonical_remote_hlc: &'a str,
    now_ms: i64,
}

impl SyncOplogRepo<'_> {
    /// Applies an incoming remote [`SyncBatchEvent`] causally and idempotently without writing
    /// echo entries back into `sync_oplog`:
    /// - Advances the local [`cbx_domain::HlcClock`] past `event.hlc_clock`.
    /// - Never resurrects a local `'tombstone'` whose `hlc_clock >= event.hlc_clock`.
    /// - Executes remote deletes (`SyncOpKind::Tombstone`) and LWW insertions/updates atomically
    ///   inside a single `IMMEDIATE` SQLite transaction, garbage-collecting orphaned CAS blobs.
    ///
    /// Returns `Ok(true)` when local active history state changed, or `Ok(false)` when skipped/idempotent.
    pub fn apply_remote_sync_event(
        &self,
        event: &SyncBatchEvent,
        now_ms: i64,
    ) -> Result<bool, StorageError> {
        let sync_uuid = event.sync_uuid.trim();
        if sync_uuid.is_empty() {
            return Err(StorageError::database(
                "remote sync event missing sync_uuid".to_owned(),
            ));
        }
        let remote_ts = HlcTimestamp::parse_sortable(&event.hlc_clock).ok_or_else(|| {
            StorageError::database(format!(
                "remote sync event has malformed HLC timestamp {:?}",
                event.hlc_clock
            ))
        })?;
        let canonical_remote_hlc = remote_ts.encode_sortable();
        self.0.hlc_clock().observe_remote(remote_ts, now_ms);

        if let Some(ref group_op) = event.group_op {
            return self.apply_remote_group_op(group_op, &canonical_remote_hlc, now_ms);
        }

        if event.op_kind == SyncOpKind::Tombstone {
            return self.apply_remote_tombstone(sync_uuid, &canonical_remote_hlc, now_ms);
        }

        let clip = event.clip.as_ref().ok_or_else(|| {
            StorageError::database(format!(
                "non-tombstone sync event {sync_uuid} missing clip envelope"
            ))
        })?;
        let ctx = RemoteClipApplyCtx {
            sync_uuid,
            canonical_remote_hlc: &canonical_remote_hlc,
            now_ms,
        };

        let (applied, orphaned_blobs, committed_blobs) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| {
                    StorageError::database(format!("apply_remote_sync_event tx: {err}"))
                })?;

            let by_uuid = find_local_item_by_uuid_tx(&tx, sync_uuid)?;
            let target = match by_uuid {
                Some(row) => Some(row),
                None => find_local_item_by_hash_tx(&tx, &clip.content_hash)?,
            };

            if let Some(existing) = &target {
                if existing.lifecycle == ClipLifecycleState::Tombstone
                    && existing.hlc_clock.as_str() >= canonical_remote_hlc.as_str()
                {
                    return Ok(false);
                }

                if existing.hlc_clock.as_str() >= canonical_remote_hlc.as_str() {
                    return Ok(false);
                }
            }
            // Materialize remote inline image formats only after the LWW guard passes so stale
            // events never leave unreferenced CAS blobs behind.
            let materialized = self.prepare_remote_clip_formats(clip)?;

            if let Some(existing) = target {
                let (stale_blobs, committed_blobs) =
                    self.apply_remote_clip_update_tx(tx, existing, clip, &materialized, &ctx)?;
                (true, stale_blobs, committed_blobs)
            } else {
                let committed_blobs =
                    self.apply_remote_clip_insert_tx(tx, clip, &materialized, &ctx)?;
                (true, BTreeSet::new(), committed_blobs)
            }
        };

        // Database references are committed; clear pending-commit markers for the blobs this
        // remote apply referenced so GC may reclaim them if they later become unreferenced.
        if !committed_blobs.is_empty() {
            self.blobs().mark_blobs_committed(&committed_blobs);
        }

        for hash in orphaned_blobs {
            self.gc_blob_if_unreferenced(&hash)?;
        }
        Ok(applied)
    }

    /// Applies a remote clip event onto an existing local row inside `tx`, superseding any
    /// conflicting local hash row and committing the transaction before returning stale blobs.
    fn apply_remote_clip_update_tx(
        &self,
        tx: Transaction<'_>,
        existing: LocalMatchRow,
        clip: &SyncClipEnvelope,
        materialized: &MaterializedRemoteClip,
        ctx: &RemoteClipApplyCtx<'_>,
    ) -> Result<(BTreeSet<String>, Vec<String>), StorageError> {
        let mut stale_blobs = BTreeSet::new();
        let mut old_pin = existing.pin_order;
        self.resolve_remote_hash_conflict_tx(
            &tx,
            &existing,
            clip,
            ctx,
            &mut old_pin,
            &mut stale_blobs,
        )?;

        let superseded_uuid = (!existing.sync_uuid.is_empty()
            && existing.sync_uuid != ctx.sync_uuid)
            .then(|| existing.sync_uuid.clone());

        let group_id = resolve_or_create_group_tx(&tx, clip.group_name.as_deref(), ctx.now_ms)?;
        let next_pin = shift_pin_neighbors(&tx, old_pin, clip.pin_order)?;
        let was_tombstone = existing.lifecycle == ClipLifecycleState::Tombstone;
        let content_changed = was_tombstone || existing.content_hash != clip.content_hash;

        if content_changed {
            for h in collect_item_format_blob_hashes_tx(&tx, existing.id)? {
                stale_blobs.insert(h);
            }
            let effective_remote_meta = crate::history_sync_export::reconcile_meta_json_otp(
                &sanitize_meta_json_for_sync(&clip.meta_json),
                clip.derived_text
                    .as_deref()
                    .or(Some(clip.search_text.as_str())),
            );
            tx.execute(
                "UPDATE clip_items
                 SET sync_uuid = ?1,
                     content_hash = ?2,
                     kind = ?3,
                     detected_subtype = ?4,
                     detected_lang = ?5,
                     preview_text = ?6,
                     search_text = ?7,
                     pinyin_index = ?8,
                     ocr_text = ?9,
                     alias = ?10,
                     derived_text = ?11,
                     thumb_ref = ?12,
                     meta_json = ?13,
                     is_pinned = ?14,
                     pin_order = ?15,
                     group_id = ?16,
                     byte_size = ?17,
                     created_at = ?18,
                     updated_at = ?19,
                     lifecycle_state = 'active',
                     deleted_at = NULL,
                     hlc_clock = ?20
                 WHERE id = ?21",
                params![
                    ctx.sync_uuid,
                    clip.content_hash,
                    clip.kind.as_str(),
                    clip.subtype.as_str(),
                    clip.detected_lang,
                    clip.preview_text,
                    clip.search_text,
                    clip.pinyin_index,
                    clip.ocr_text,
                    clip.alias,
                    clip.derived_text,
                    materialized.thumb_ref,
                    effective_remote_meta,
                    i64::from(clip.is_favorite),
                    next_pin,
                    group_id,
                    materialized.byte_size as i64,
                    clip.created_at,
                    clip.updated_at,
                    ctx.canonical_remote_hlc,
                    existing.id,
                ],
            )
            .map_err(|err| StorageError::database(format!("update remote content row: {err}")))?;
            replace_item_formats_tx(&tx, existing.id, &materialized.formats)?;
        } else {
            let merged_ocr = if clip.ocr_text.is_empty() {
                existing.ocr_text.as_str()
            } else {
                clip.ocr_text.as_str()
            };
            let merged_meta = crate::history_sync_export::reconcile_meta_json_otp(
                &existing.meta_json,
                clip.derived_text
                    .as_deref()
                    .or(Some(clip.search_text.as_str())),
            );
            tx.execute(
                "UPDATE clip_items
                 SET sync_uuid = ?1,
                     ocr_text = ?2,
                     alias = ?3,
                     derived_text = ?4,
                     meta_json = ?5,
                     is_pinned = ?6,
                     pin_order = ?7,
                     group_id = ?8,
                     updated_at = ?9,
                     lifecycle_state = 'active',
                     deleted_at = NULL,
                     hlc_clock = ?10
                 WHERE id = ?11",
                params![
                    ctx.sync_uuid,
                    merged_ocr,
                    clip.alias,
                    clip.derived_text,
                    merged_meta,
                    i64::from(clip.is_favorite),
                    next_pin,
                    group_id,
                    clip.updated_at,
                    ctx.canonical_remote_hlc,
                    existing.id,
                ],
            )
            .map_err(|err| StorageError::database(format!("update remote metadata row: {err}")))?;
            merge_missing_item_formats_tx(&tx, existing.id, &materialized.formats)?;
        }

        replace_item_tags_silent_tx(&tx, existing.id, &clip.tags, ctx.now_ms)?;

        if let Some(old_uuid) = superseded_uuid {
            // Broadcast a tombstone for the superseded duplicate UUID so third peers
            // never resurrect a later-deleted item through the retired UUID.
            let supersede_hlc = self.next_hlc_sortable(ctx.now_ms);
            let payload = json!({
                "reason": "superseded_by_hash_merge",
                "winner_uuid": ctx.sync_uuid,
            })
            .to_string();
            append_sync_oplog_tx(
                &tx,
                &old_uuid,
                SyncOpKind::Tombstone,
                &supersede_hlc,
                &payload,
                ctx.now_ms,
            )?;
        }

        tx.commit()
            .map_err(|err| StorageError::database(format!("commit remote update tx: {err}")))?;
        let committed = collect_materialized_blob_hashes(materialized);
        Ok((stale_blobs, committed))
    }

    /// Summarily tombstones a conflicting local row with a different sync UUID that owns the
    /// same content hash as the incoming remote clip.
    fn resolve_remote_hash_conflict_tx(
        &self,
        tx: &Transaction<'_>,
        existing: &LocalMatchRow,
        clip: &SyncClipEnvelope,
        ctx: &RemoteClipApplyCtx<'_>,
        old_pin: &mut Option<i64>,
        stale_blobs: &mut BTreeSet<String>,
    ) -> Result<(), StorageError> {
        if existing.content_hash != clip.content_hash
            && let Some(conflict) = find_local_item_by_hash_tx(tx, &clip.content_hash)?
            && conflict.id != existing.id
        {
            if let Some(removed) = conflict.pin_order {
                shift_pin_neighbors(tx, Some(removed), None)?;
                let current = *old_pin;
                *old_pin = current.map(|slot| slot - i64::from(slot > removed));
            }
            for h in tombstone_item_silent_tx(
                tx,
                conflict.id,
                &conflict.sync_uuid,
                ctx.canonical_remote_hlc,
                ctx.now_ms,
            )? {
                stale_blobs.insert(h);
            }
            let placeholder_hash = format!("tombstone:{}:{}", conflict.id, conflict.sync_uuid);
            tx.execute(
                "UPDATE clip_items SET content_hash = ?1 WHERE id = ?2",
                params![placeholder_hash, conflict.id],
            )
            .map_err(|err| {
                StorageError::database(format!("relabel superseded conflict content_hash: {err}"))
            })?;
            if !conflict.sync_uuid.is_empty() && conflict.sync_uuid != ctx.sync_uuid {
                let supersede_hlc = self.next_hlc_sortable(ctx.now_ms);
                let payload = json!({
                    "reason": "superseded_by_hash_conflict",
                    "winner_uuid": ctx.sync_uuid,
                })
                .to_string();
                append_sync_oplog_tx(
                    tx,
                    &conflict.sync_uuid,
                    SyncOpKind::Tombstone,
                    &supersede_hlc,
                    &payload,
                    ctx.now_ms,
                )?;
            }
        }
        Ok(())
    }

    /// Inserts a brand-new remote clip row (with formats and tags) inside `tx` and commits it.
    fn apply_remote_clip_insert_tx(
        &self,
        tx: Transaction<'_>,
        clip: &SyncClipEnvelope,
        materialized: &MaterializedRemoteClip,
        ctx: &RemoteClipApplyCtx<'_>,
    ) -> Result<Vec<String>, StorageError> {
        let group_id = resolve_or_create_group_tx(&tx, clip.group_name.as_deref(), ctx.now_ms)?;
        tx.execute(
            "INSERT INTO clip_items (
                content_hash, kind, detected_subtype, detected_lang,
                preview_text, search_text, pinyin_index, ocr_text, alias,
                derived_text, thumb_ref, meta_json,
                source_app_name, source_app_id, is_pinned, pin_order, group_id,
                use_count, byte_size, created_at, updated_at,
                sync_uuid, lifecycle_state, hlc_clock
            ) VALUES (
                ?1, ?2, ?3, ?4,
                ?5, ?6, ?7, ?8, ?9,
                ?10, ?11, ?12,
                NULL, NULL, ?13, ?14, ?15,
                1, ?16, ?17, ?18,
                ?19, 'active', ?20
            )",
            params![
                clip.content_hash,
                clip.kind.as_str(),
                clip.subtype.as_str(),
                clip.detected_lang,
                clip.preview_text,
                clip.search_text,
                clip.pinyin_index,
                clip.ocr_text,
                clip.alias,
                clip.derived_text,
                materialized.thumb_ref,
                crate::history_sync_export::reconcile_meta_json_otp(
                    &sanitize_meta_json_for_sync(&clip.meta_json),
                    clip.derived_text
                        .as_deref()
                        .or(Some(clip.search_text.as_str())),
                ),
                i64::from(clip.is_favorite),
                shift_pin_neighbors(&tx, None, clip.pin_order)?,
                group_id,
                materialized.byte_size as i64,
                clip.created_at,
                clip.updated_at,
                ctx.sync_uuid,
                ctx.canonical_remote_hlc,
            ],
        )
        .map_err(|err| StorageError::database(format!("insert remote clip row: {err}")))?;

        let item_id = tx.last_insert_rowid();
        replace_item_formats_tx(&tx, item_id, &materialized.formats)?;
        replace_item_tags_silent_tx(&tx, item_id, &clip.tags, ctx.now_ms)?;

        tx.commit()
            .map_err(|err| StorageError::database(format!("commit remote insert tx: {err}")))?;
        Ok(collect_materialized_blob_hashes(materialized))
    }

    fn apply_remote_tombstone(
        &self,
        sync_uuid: &str,
        remote_hlc: &str,
        now_ms: i64,
    ) -> Result<bool, StorageError> {
        let (deleted_active, orphaned_blobs) = {
            let mut conn = self.lock_conn()?;
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|err| StorageError::database(format!("remote tombstone tx: {err}")))?;

            let Some(existing) = find_local_item_by_uuid_tx(&tx, sync_uuid)? else {
                let guard_hash = format!("tombstone:{sync_uuid}");
                tx.execute(
                    "INSERT OR IGNORE INTO clip_items (
                        content_hash, kind, detected_subtype, preview_text, search_text,
                        pinyin_index, ocr_text, alias, meta_json, is_pinned, use_count,
                        byte_size, created_at, updated_at, sync_uuid, lifecycle_state,
                        deleted_at, hlc_clock
                    ) VALUES (
                        ?1, 'text', 'plain', '', '',
                        '', '', '', '{}', 0, 0,
                        0, ?2, ?2, ?3, 'tombstone',
                        ?2, ?4
                    )",
                    params![guard_hash, now_ms, sync_uuid, remote_hlc],
                )
                .map_err(|err| {
                    StorageError::database(format!("insert remote tombstone guard: {err}"))
                })?;
                tx.commit().map_err(|err| {
                    StorageError::database(format!("commit remote tombstone guard: {err}"))
                })?;
                return Ok(false);
            };

            if existing.lifecycle == ClipLifecycleState::Tombstone {
                if remote_hlc > existing.hlc_clock.as_str() {
                    tx.execute(
                        "UPDATE clip_items SET hlc_clock = ?1 WHERE id = ?2",
                        params![remote_hlc, existing.id],
                    )
                    .map_err(|err| {
                        StorageError::database(format!("advance tombstone hlc: {err}"))
                    })?;
                    tx.commit().map_err(|err| {
                        StorageError::database(format!("commit tombstone hlc advance: {err}"))
                    })?;
                }
                return Ok(false);
            }

            if remote_hlc <= existing.hlc_clock.as_str() {
                return Ok(false);
            }

            let blobs = tombstone_item_silent_tx(&tx, existing.id, sync_uuid, remote_hlc, now_ms)?;
            shift_pin_neighbors(&tx, existing.pin_order, None)?;
            tx.commit()
                .map_err(|err| StorageError::database(format!("commit remote tombstone: {err}")))?;
            (true, blobs)
        };

        for hash in orphaned_blobs {
            self.gc_blob_if_unreferenced(&hash)?;
        }
        Ok(deleted_active)
    }

    fn apply_remote_group_op(
        &self,
        group_op: &SyncGroupOp,
        remote_hlc: &str,
        now_ms: i64,
    ) -> Result<bool, StorageError> {
        use crate::history_maintenance::{group_clock_allows_tx, record_group_clock_tx};

        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|err| StorageError::database(format!("remote group op tx: {err}")))?;

        let changed = match group_op {
            SyncGroupOp::Create { name } => {
                let clean = validate_group_name(name)?;
                if !group_clock_allows_tx(&tx, clean, remote_hlc)? {
                    false
                } else {
                    record_group_clock_tx(&tx, clean, remote_hlc, false)?;
                    tx.execute(
                        "INSERT OR IGNORE INTO groups (name, created_at) VALUES (?1, ?2)",
                        params![clean, now_ms],
                    )
                    .map_err(|err| StorageError::database(format!("remote group create: {err}")))?
                        > 0
                }
            }
            SyncGroupOp::Rename { from_name, to_name } => {
                let clean_from = validate_group_name(from_name)?;
                let clean_to = validate_group_name(to_name)?;
                if clean_from == clean_to {
                    false
                } else {
                    let allow_from = group_clock_allows_tx(&tx, clean_from, remote_hlc)?;
                    let allow_to = group_clock_allows_tx(&tx, clean_to, remote_hlc)?;
                    if !allow_from && !allow_to {
                        false
                    } else {
                        let from_id: Option<i64> = tx
                            .query_row(
                                "SELECT id FROM groups WHERE name = ?1",
                                params![clean_from],
                                |r| r.get(0),
                            )
                            .optional()
                            .map_err(|err| {
                                StorageError::database(format!(
                                    "remote group rename lookup from: {err}"
                                ))
                            })?;
                        let to_id: Option<i64> = tx
                            .query_row(
                                "SELECT id FROM groups WHERE name = ?1",
                                params![clean_to],
                                |r| r.get(0),
                            )
                            .optional()
                            .map_err(|err| {
                                StorageError::database(format!(
                                    "remote group rename lookup to: {err}"
                                ))
                            })?;

                        if allow_from {
                            record_group_clock_tx(&tx, clean_from, remote_hlc, true)?;
                        }
                        if allow_to {
                            record_group_clock_tx(&tx, clean_to, remote_hlc, false)?;
                        }

                        match (allow_from, allow_to, from_id, to_id) {
                            (true, true, Some(src), Some(dst)) if src != dst => {
                                tx.execute(
                                    "UPDATE clip_items SET group_id = ?1 WHERE group_id = ?2",
                                    params![dst, src],
                                )
                                .map_err(|err| {
                                    StorageError::database(format!(
                                        "remote group merge items: {err}"
                                    ))
                                })?;
                                tx.execute("DELETE FROM groups WHERE id = ?1", params![src])
                                    .map_err(|err| {
                                        StorageError::database(format!(
                                            "remote group delete merged old name: {err}"
                                        ))
                                    })?;
                                true
                            }
                            (true, true, Some(src), None) => {
                                tx.execute(
                                    "UPDATE groups SET name = ?1 WHERE id = ?2",
                                    params![clean_to, src],
                                )
                                .map_err(|err| {
                                    StorageError::database(format!(
                                        "remote group rename update: {err}"
                                    ))
                                })?;
                                true
                            }
                            (_, true, _, None) => {
                                tx.execute(
                                    "INSERT OR IGNORE INTO groups (name, created_at) VALUES (?1, ?2)",
                                    params![clean_to, now_ms],
                                )
                                .map_err(|err| {
                                    StorageError::database(format!(
                                        "remote group rename ensure target: {err}"
                                    ))
                                })? > 0
                            }
                            (true, false, Some(src), _) => {
                                tx.execute(
                                    "UPDATE clip_items SET group_id = NULL WHERE group_id = ?1",
                                    params![src],
                                )
                                .map_err(|err| {
                                    StorageError::database(format!(
                                        "remote group rename ungroup stale source: {err}"
                                    ))
                                })?;
                                tx.execute("DELETE FROM groups WHERE id = ?1", params![src])
                                    .map_err(|err| {
                                        StorageError::database(format!(
                                            "remote group delete stale source: {err}"
                                        ))
                                    })?;
                                true
                            }
                            _ => false,
                        }
                    }
                }
            }
            SyncGroupOp::Delete { name } => {
                let clean = validate_group_name(name)?;
                if !group_clock_allows_tx(&tx, clean, remote_hlc)? {
                    false
                } else {
                    record_group_clock_tx(&tx, clean, remote_hlc, true)?;
                    let target_id: Option<i64> = tx
                        .query_row(
                            "SELECT id FROM groups WHERE name = ?1",
                            params![clean],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|err| {
                            StorageError::database(format!("remote group delete lookup: {err}"))
                        })?;
                    if let Some(gid) = target_id {
                        tx.execute(
                            "UPDATE clip_items SET group_id = NULL WHERE group_id = ?1",
                            params![gid],
                        )
                        .map_err(|err| {
                            StorageError::database(format!(
                                "remote group delete ungroup items: {err}"
                            ))
                        })?;
                        tx.execute("DELETE FROM groups WHERE id = ?1", params![gid])
                            .map_err(|err| {
                                StorageError::database(format!("remote group delete row: {err}"))
                            })?;
                        true
                    } else {
                        false
                    }
                }
            }
        };

        tx.commit()
            .map_err(|err| StorageError::database(format!("commit remote group op tx: {err}")))?;
        Ok(changed)
    }

    /// Collects blob hashes materialized for a remote clip so pending-commit markers can be
    /// cleared once the SQLite transaction referencing them has committed.
    fn prepare_remote_clip_formats(
        &self,
        clip: &SyncClipEnvelope,
    ) -> Result<MaterializedRemoteClip, StorageError> {
        let mut formats = Vec::with_capacity(clip.formats.len());
        for fmt in &clip.formats {
            if let Some(ref hash) = fmt.blob_hash
                && !hash.is_empty()
            {
                formats.push(NewFormatRecord::canonical_blob(
                    fmt.format_name.clone(),
                    hash.clone(),
                    fmt.byte_size,
                ));
            } else if let Some(ref inline) = fmt.inline_data {
                if fmt.format_name == CANONICAL_MIME_IMAGE_PNG {
                    let hash = self.blobs().put_bytes(inline)?;
                    formats.push(NewFormatRecord::canonical_blob(
                        CANONICAL_MIME_IMAGE_PNG,
                        hash,
                        inline.len() as u64,
                    ));
                } else {
                    formats.push(NewFormatRecord::canonical_inline(
                        fmt.format_name.clone(),
                        inline.clone(),
                    ));
                }
            }
        }

        match clip.kind {
            ClipKind::Text | ClipKind::RichText => {
                if formats.is_empty() {
                    formats.push(NewFormatRecord::canonical_inline(
                        CANONICAL_MIME_TEXT_PLAIN,
                        clip.search_text.as_bytes().to_vec(),
                    ));
                }
                let byte_size = formats
                    .iter()
                    .map(|f| f.byte_size)
                    .fold(0u64, u64::saturating_add)
                    .max(clip.search_text.len() as u64);
                Ok(MaterializedRemoteClip {
                    thumb_ref: None,
                    byte_size,
                    formats,
                })
            }
            ClipKind::Image => {
                let (blob_hash, byte_size) = formats
                    .iter()
                    .find(|f| f.format_name == CANONICAL_MIME_IMAGE_PNG)
                    .and_then(|f| f.blob_hash.clone().map(|h| (h, f.byte_size)))
                    .ok_or_else(|| {
                        StorageError::blob_io(
                            "remote image sync event missing canonical image/png blob_hash"
                                .to_owned(),
                        )
                    })?;

                let png_bytes = self.blobs().get_image_png_bytes(&blob_hash)?;
                let thumb_ref = self.blobs().put_image_thumbnail(&png_bytes).ok();

                Ok(MaterializedRemoteClip {
                    thumb_ref,
                    byte_size,
                    formats,
                })
            }
            ClipKind::Files => {
                if formats.is_empty() {
                    formats.push(NewFormatRecord::canonical_inline(
                        CANONICAL_MIME_URI_LIST,
                        clip.search_text.as_bytes().to_vec(),
                    ));
                }
                let byte_size = formats
                    .iter()
                    .map(|f| f.byte_size)
                    .fold(0u64, u64::saturating_add);
                Ok(MaterializedRemoteClip {
                    thumb_ref: None,
                    byte_size,
                    formats,
                })
            }
        }
    }
}

fn find_local_item_by_uuid_tx(
    tx: &Transaction<'_>,
    sync_uuid: &str,
) -> Result<Option<LocalMatchRow>, StorageError> {
    tx.query_row(
        "SELECT id, COALESCE(sync_uuid, ''), content_hash, lifecycle_state, hlc_clock, pin_order, ocr_text, meta_json
         FROM clip_items
         WHERE sync_uuid = ?1",
        params![sync_uuid],
        map_local_match_row,
    )
    .optional()
    .map_err(|err| StorageError::database(format!("lookup local item by sync_uuid: {err}")))
}

fn find_local_item_by_hash_tx(
    tx: &Transaction<'_>,
    content_hash: &str,
) -> Result<Option<LocalMatchRow>, StorageError> {
    tx.query_row(
        "SELECT id, COALESCE(sync_uuid, ''), content_hash, lifecycle_state, hlc_clock, pin_order, ocr_text, meta_json
         FROM clip_items
         WHERE content_hash = ?1",
        params![content_hash],
        map_local_match_row,
    )
    .optional()
    .map_err(|err| StorageError::database(format!("lookup local item by content_hash: {err}")))
}

fn map_local_match_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LocalMatchRow> {
    let lifecycle_raw: String = r.get(3)?;
    Ok(LocalMatchRow {
        id: r.get(0)?,
        sync_uuid: r.get(1)?,
        content_hash: r.get(2)?,
        lifecycle: ClipLifecycleState::parse(&lifecycle_raw),
        hlc_clock: r.get(4)?,
        pin_order: r.get(5)?,
        ocr_text: r.get(6)?,
        meta_json: r.get(7)?,
    })
}

fn resolve_or_create_group_tx(
    tx: &Transaction<'_>,
    group_name: Option<&str>,
    now_ms: i64,
) -> Result<Option<i64>, StorageError> {
    let Some(trimmed) = group_name
        .map(crate::history_maintenance::validate_group_name)
        .transpose()?
    else {
        return Ok(None);
    };
    tx.execute(
        "INSERT OR IGNORE INTO groups (name, created_at) VALUES (?1, ?2)",
        params![trimmed, now_ms],
    )
    .map_err(|err| StorageError::database(format!("create remote group {trimmed}: {err}")))?;

    let gid: i64 = tx
        .query_row(
            "SELECT id FROM groups WHERE name = ?1",
            params![trimmed],
            |r| r.get(0),
        )
        .map_err(|err| StorageError::database(format!("lookup remote group {trimmed}: {err}")))?;
    Ok(Some(gid))
}

fn replace_item_tags_silent_tx(
    tx: &Transaction<'_>,
    item_id: i64,
    tags: &[String],
    now_ms: i64,
) -> Result<(), StorageError> {
    tx.execute("DELETE FROM item_tags WHERE item_id = ?1", params![item_id])
        .map_err(|err| StorageError::database(format!("clear item_tags silent: {err}")))?;

    let mut seen_lower = BTreeSet::new();
    for raw in tags {
        if let Some(clean) = normalize_tag_input(raw)
            && seen_lower.insert(clean.to_lowercase())
        {
            let (tag_id, _) = resolve_or_insert_tag_tx(tx, &clean, now_ms)?;
            tx.execute(
                "INSERT OR IGNORE INTO item_tags (item_id, tag_id) VALUES (?1, ?2)",
                params![item_id, tag_id],
            )
            .map_err(|err| StorageError::database(format!("insert item_tag silent: {err}")))?;
        }
    }
    Ok(())
}

/// Converts a local row into `'tombstone'` state inside `tx` without appending an echo entry to
/// `sync_oplog`, returning deduplicated CAS blob hashes eligible for post-commit GC.
fn tombstone_item_silent_tx(
    tx: &Transaction<'_>,
    item_id: i64,
    sync_uuid: &str,
    hlc: &str,
    now_ms: i64,
) -> Result<Vec<String>, StorageError> {
    let mut blobs = BTreeSet::new();
    let thumb_ref: Option<String> = tx
        .query_row(
            "SELECT thumb_ref FROM clip_items WHERE id = ?1",
            params![item_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|err| StorageError::database(format!("silent tombstone read refs: {err}")))?
        .flatten();

    if let Some(t) = thumb_ref {
        blobs.insert(t);
    }
    for hash in collect_item_format_blob_hashes_tx(tx, item_id)? {
        blobs.insert(hash);
    }

    tx.execute("DELETE FROM item_tags WHERE item_id = ?1", params![item_id])
        .map_err(|err| StorageError::database(format!("silent tombstone clear tags: {err}")))?;
    tx.execute(
        "DELETE FROM item_formats WHERE item_id = ?1",
        params![item_id],
    )
    .map_err(|err| StorageError::database(format!("silent tombstone clear formats: {err}")))?;

    tx.execute(
        "UPDATE clip_items
         SET sync_uuid = ?1,
             is_pinned = 0,
             pin_order = NULL,
             group_id = NULL,
             lifecycle_state = 'tombstone',
             deleted_at = ?2,
             thumb_ref = NULL,
             derived_text = NULL,
             preview_text = '',
             alias = '',
             search_text = '',
             pinyin_index = '',
             ocr_text = '',
             meta_json = '{}',
             byte_size = 0,
             hlc_clock = ?3
         WHERE id = ?4",
        params![sync_uuid, now_ms, hlc, item_id],
    )
    .map_err(|err| StorageError::database(format!("silent tombstone update row: {err}")))?;

    Ok(blobs.into_iter().collect())
}

#[cfg(test)]
mod group_lww_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use cbx_domain::HlcClock;

    use super::*;
    use crate::{BlobStore, HistoryStore};

    fn open_temp_store(
        tag: &str,
    ) -> Result<(std::path::PathBuf, HistoryStore), Box<dyn std::error::Error>> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "cbx_group_lww_{tag}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let blobs = Arc::new(BlobStore::new(dir.join("blobs"))?);
        let store = HistoryStore::open(&dir.join("history.db"), blobs)?;
        Ok((dir, store))
    }

    fn make_group_event(uuid: &str, hlc: &str, op: SyncGroupOp) -> SyncBatchEvent {
        SyncBatchEvent {
            sync_uuid: uuid.to_owned(),
            op_kind: SyncOpKind::Metadata,
            hlc_clock: hlc.to_owned(),
            created_at_ms: 1_000,
            clip: None,
            group_op: Some(op),
        }
    }

    #[test]
    fn counterexample_out_of_order_group_delete_and_recreate_converge_identically()
    -> Result<(), Box<dyn std::error::Error>> {
        let (dir_a, store_a) = open_temp_store("order_a")?;
        let (dir_b, store_b) = open_temp_store("order_b")?;

        // Both replicas start with the same group "Work" created at t = 1_000.
        store_a.taxonomy().create_group("Work", 1_000)?;
        store_b.taxonomy().create_group("Work", 1_000)?;

        let clock = HlcClock::new(0xABCD);
        let hlc_delete = clock.tick_local(2_000).encode_sortable();
        let hlc_recreate = clock.tick_local(3_000).encode_sortable();

        let ev_delete = make_group_event(
            "group-del-1",
            &hlc_delete,
            SyncGroupOp::Delete {
                name: "Work".to_owned(),
            },
        );
        let ev_recreate = make_group_event(
            "group-create-2",
            &hlc_recreate,
            SyncGroupOp::Create {
                name: "Work".to_owned(),
            },
        );

        // Replica A receives delete first, then newer recreate.
        store_a
            .sync_oplog()
            .apply_remote_sync_event(&ev_delete, 4_000)?;
        store_a
            .sync_oplog()
            .apply_remote_sync_event(&ev_recreate, 4_000)?;

        // Replica B receives newer recreate first, then stale delete.
        store_b
            .sync_oplog()
            .apply_remote_sync_event(&ev_recreate, 4_000)?;
        store_b
            .sync_oplog()
            .apply_remote_sync_event(&ev_delete, 4_000)?;

        let groups_a: Vec<String> = store_a
            .taxonomy()
            .list_groups()?
            .into_iter()
            .map(|g| g.name)
            .collect();
        let groups_b: Vec<String> = store_b
            .taxonomy()
            .list_groups()?
            .into_iter()
            .map(|g| g.name)
            .collect();
        assert_eq!(groups_a, vec!["Work".to_owned()]);
        assert_eq!(groups_b, vec!["Work".to_owned()]);

        let _ = std::fs::remove_dir_all(dir_a);
        let _ = std::fs::remove_dir_all(dir_b);
        Ok(())
    }

    #[test]
    fn property_group_create_delete_permutations_always_converge_to_latest_hlc()
    -> Result<(), Box<dyn std::error::Error>> {
        let clock = HlcClock::new(0x4242);
        let h1 = clock.tick_local(10_000).encode_sortable();
        let h2 = clock.tick_local(20_000).encode_sortable();
        let h3 = clock.tick_local(30_000).encode_sortable();

        let events = [
            make_group_event(
                "e1",
                &h1,
                SyncGroupOp::Create {
                    name: "Alpha".to_owned(),
                },
            ),
            make_group_event(
                "e2",
                &h2,
                SyncGroupOp::Delete {
                    name: "Alpha".to_owned(),
                },
            ),
            make_group_event(
                "e3",
                &h3,
                SyncGroupOp::Create {
                    name: "Alpha".to_owned(),
                },
            ),
        ];

        // All 6 delivery orders of [e1, e2, e3] must converge to having "Alpha" present.
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for (idx, order) in orders.iter().enumerate() {
            let (dir, store) = open_temp_store(&format!("perm_{idx}"))?;
            for &i in order {
                store
                    .sync_oplog()
                    .apply_remote_sync_event(&events[i], 40_000)?;
            }
            let names: Vec<String> = store
                .taxonomy()
                .list_groups()?
                .into_iter()
                .map(|g| g.name)
                .collect();
            assert_eq!(
                names,
                vec!["Alpha".to_owned()],
                "diverged for order {order:?}"
            );
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }
}
