//! Clip ingestion, CRUD, taxonomy (groups and tags), retention eviction, OTP expiry, and archive
//! import/export mutations for [`CoreEngine`], synchronized via [`MutationEffects`].

use cbx_domain::{
    CbxExportStats, CbxImportStats, DeletedClipSnapshot, DittoImportStats, UndoCaptureBudget,
};
use std::path::Path;

use cbx_domain::{
    CapturedClipboardEvent, ClipItemId, ClipboardXError, GroupId, PinMoveDirection,
    PortablePreferences,
};

use crate::archive::CbxArchive;
use crate::clip_ops::{self, current_unix_ms};
use crate::ditto::import_ditto_database;
use crate::ingest_coalesce::is_safe_to_retract_transient;

use super::{CoreEngine, MutationEffects, seed_borrow_tracker_from_hot_index};

impl CoreEngine {
    pub fn ingest_event(
        &mut self,
        event: CapturedClipboardEvent,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        let captured_at_ms = event.captured_at_ms;
        let revert_hint: Option<(ClipItemId, String)> = self
            .borrow_tracker
            .revert_plain_target(captured_at_ms)
            .map(|(id, hash)| (id, hash.to_owned()));
        let revert_ref = revert_hint.as_ref().map(|(id, h)| (*id, h.as_str()));

        let Some(outcome) =
            clip_ops::ingest_event_detailed(&self.store, event, &self.config, revert_ref)?
        else {
            return Ok(None);
        };

        let id = outcome.id;
        if let Some(transient_id) = self.borrow_tracker.observe_ingest(&outcome)
            && transient_id != id
            && let Ok(transient_item) = self.store.clips().get_item(transient_id)
            && is_safe_to_retract_transient(&transient_item.summary)
        {
            self.store.clips().delete_item(transient_id)?;
            let _ = self.hot_index.remove(transient_id);
        }

        if self.daemon_headless {
            self.store.shrink_memory();
            self.notify_daemon_mutation();
            return Ok(Some(id));
        }

        self.upsert_hot_item_from_storage(id)?;
        self.apply_effects(
            MutationEffects::TOTAL_COUNT
                | MutationEffects::TAGS_AND_EVICTION
                | MutationEffects::BACKGROUND_SNAPSHOT,
        )?;
        Ok(Some(id))
    }

    pub fn create_text_item(
        &mut self,
        text: &str,
        alias: &str,
        group_id: Option<GroupId>,
    ) -> Result<ClipItemId, ClipboardXError> {
        let id = clip_ops::create_text_item(&self.store, text, alias, group_id)?;
        self.borrow_tracker
            .record_direct_active_mutation(id, Some(text), current_unix_ms());
        self.upsert_hot_item_from_storage(id)?;
        self.apply_effects(MutationEffects::TOTAL_COUNT | MutationEffects::SNAPSHOT)?;
        Ok(id)
    }

    pub fn update_item_text(
        &mut self,
        id: ClipItemId,
        new_text: &str,
    ) -> Result<ClipItemId, ClipboardXError> {
        let was_top_pinned = self
            .hot_index
            .get_summary(id)
            .is_some_and(|s| s.is_top_pinned());
        let final_id = clip_ops::update_item_text(&self.store, id, new_text)?;
        let mut effects = MutationEffects::TOTAL_COUNT
            | MutationEffects::TAGS_AND_EVICTION
            | MutationEffects::SNAPSHOT;
        if final_id != id {
            let _ = self.hot_index.remove(id);
            self.borrow_tracker.forget_item(id);
            if was_top_pinned {
                effects = effects | MutationEffects::PIN_ORDERS;
            }
        }
        self.borrow_tracker.record_direct_active_mutation(
            final_id,
            Some(new_text),
            current_unix_ms(),
        );
        self.upsert_hot_item_from_storage(final_id)?;
        self.apply_effects(effects)?;
        Ok(final_id)
    }

    pub fn toggle_favorite(&mut self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        let favorite = self.store.clips().toggle_favorite(id)?;
        if !self.hot_index.update_favorite(id, favorite) && favorite {
            self.upsert_hot_item_from_storage(id)?;
        }
        self.apply_effects(MutationEffects::SNAPSHOT)?;
        Ok(favorite)
    }

    pub fn pin_item(&mut self, id: ClipItemId) -> Result<i64, ClipboardXError> {
        let order = self.store.clips().pin_item(id)?;
        self.apply_effects(MutationEffects::PIN_ORDERS | MutationEffects::SNAPSHOT)?;
        Ok(order)
    }

    pub fn unpin_item(&mut self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        let changed = self.store.clips().unpin_item(id)?;
        if changed {
            self.apply_effects(MutationEffects::PIN_ORDERS | MutationEffects::SNAPSHOT)?;
        }
        Ok(changed)
    }

    pub fn move_pinned_item(
        &mut self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, ClipboardXError> {
        let next = self.store.clips().move_pinned_item(id, direction)?;
        if next.is_some() {
            self.apply_effects(MutationEffects::PIN_ORDERS | MutationEffects::SNAPSHOT)?;
        }
        Ok(next)
    }

    pub fn move_pinned_to(
        &mut self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, ClipboardXError> {
        let next = self.store.clips().move_pinned_to(id, target_index)?;
        if next.is_some() {
            self.apply_effects(MutationEffects::PIN_ORDERS | MutationEffects::SNAPSHOT)?;
        }
        Ok(next)
    }

    pub fn record_paste_usage(
        &mut self,
        id: ClipItemId,
        target_app_name: Option<&str>,
        move_to_top: bool,
    ) -> Result<bool, ClipboardXError> {
        let promoted = self.store.clips().record_paste_usage(
            id,
            target_app_name,
            current_unix_ms(),
            move_to_top,
        )?;
        if self.hot_index.contains(id) || promoted {
            self.upsert_hot_item_from_storage(id)?;
        }
        self.apply_effects(MutationEffects::SNAPSHOT)?;
        Ok(promoted)
    }

    pub fn update_alias(&mut self, id: ClipItemId, alias: &str) -> Result<(), ClipboardXError> {
        let trimmed = alias.trim();
        self.store.clips().update_alias(id, trimmed)?;
        let _ = self.hot_index.update_alias(id, trimmed);
        self.apply_effects(MutationEffects::SNAPSHOT)
    }

    pub fn set_derived_text(
        &mut self,
        id: ClipItemId,
        derived_text: Option<&str>,
    ) -> Result<(), ClipboardXError> {
        self.store
            .clips()
            .set_derived_text(id, derived_text, current_unix_ms())?;
        if self.hot_index.contains(id) {
            self.upsert_hot_item_from_storage(id)?;
        }
        self.apply_effects(MutationEffects::SNAPSHOT)
    }

    pub fn update_ocr_text(
        &mut self,
        id: ClipItemId,
        ocr_text: &str,
    ) -> Result<(), ClipboardXError> {
        self.store.clips().update_ocr_text(id, ocr_text)?;
        if self.daemon_headless {
            self.store.shrink_memory();
            self.notify_daemon_mutation();
            return Ok(());
        }
        let _ = self.hot_index.update_ocr_text(id, ocr_text);
        self.apply_effects(MutationEffects::BACKGROUND_SNAPSHOT)
    }

    pub fn create_group(&mut self, name: &str) -> Result<GroupId, ClipboardXError> {
        let gid = self
            .store
            .taxonomy()
            .create_group(name, current_unix_ms())?;
        self.apply_effects(MutationEffects::GROUPS | MutationEffects::SNAPSHOT)?;
        Ok(gid)
    }

    pub fn rename_group(&mut self, id: GroupId, new_name: &str) -> Result<String, ClipboardXError> {
        let renamed = self.store.taxonomy().rename_group(id, new_name)?;
        self.apply_effects(MutationEffects::GROUPS | MutationEffects::SNAPSHOT)?;
        Ok(renamed)
    }

    pub fn delete_group(&mut self, id: GroupId) -> Result<(), ClipboardXError> {
        self.store.taxonomy().delete_group(id)?;
        if self.view_filter.active_group_id == Some(id) {
            self.view_filter.active_group_id = None;
        }
        self.hot_index.clear_deleted_group(id);
        self.apply_effects(MutationEffects::GROUPS | MutationEffects::SNAPSHOT)
    }

    pub fn assign_group(
        &mut self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), ClipboardXError> {
        self.store.taxonomy().assign_group(item_id, group_id)?;
        if !self.hot_index.update_group(item_id, group_id) && group_id.is_some() {
            self.upsert_hot_item_from_storage(item_id)?;
        }
        self.apply_effects(MutationEffects::SNAPSHOT)
    }

    pub fn assign_group_batch(
        &mut self,
        ids: &[ClipItemId],
        group_id: Option<GroupId>,
    ) -> Result<usize, ClipboardXError> {
        let updated = self.store.taxonomy().assign_group_batch(ids, group_id)?;
        if updated > 0 {
            let mut candidates = Vec::new();
            for &item_id in ids {
                if !self.hot_index.update_group(item_id, group_id)
                    && group_id.is_some()
                    && let Ok(cand) = self.store.clips().load_hot_candidate_by_id(item_id)
                {
                    candidates.push(cand);
                }
            }
            self.hot_index.upsert_batch(candidates);
            self.apply_effects(MutationEffects::SNAPSHOT)?;
        }
        Ok(updated)
    }

    pub fn add_item_tags(
        &mut self,
        id: ClipItemId,
        tags: Vec<String>,
    ) -> Result<Vec<String>, ClipboardXError> {
        let taxonomy = self.store.taxonomy();
        let refs: Vec<&str> = tags.iter().map(String::as_str).collect();
        let _ = taxonomy.add_item_tags(id, &refs, current_unix_ms())?;
        let final_tags = taxonomy.list_item_tags(id)?;
        if !self.hot_index.update_tags(id, final_tags.clone()) && !final_tags.is_empty() {
            self.upsert_hot_item_from_storage(id)?;
        }
        self.apply_effects(MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT)?;
        Ok(final_tags)
    }

    pub fn add_item_tag(
        &mut self,
        id: ClipItemId,
        tag: impl AsRef<str>,
    ) -> Result<Vec<String>, ClipboardXError> {
        self.add_item_tags(id, vec![tag.as_ref().to_owned()])
    }

    pub fn remove_item_tag(
        &mut self,
        id: ClipItemId,
        tag: impl AsRef<str>,
    ) -> Result<Vec<String>, ClipboardXError> {
        let taxonomy = self.store.taxonomy();
        let _ = taxonomy.remove_item_tag(id, tag.as_ref(), current_unix_ms())?;
        let tags = taxonomy.list_item_tags(id)?;
        let _ = self.hot_index.update_tags(id, tags.clone());
        self.apply_effects(MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT)?;
        Ok(tags)
    }

    pub fn set_item_tags(
        &mut self,
        id: ClipItemId,
        tags: Vec<String>,
    ) -> Result<Vec<String>, ClipboardXError> {
        let final_tags = self
            .store
            .taxonomy()
            .set_item_tags(id, &tags, current_unix_ms())?;
        if !self.hot_index.update_tags(id, final_tags.clone()) && !final_tags.is_empty() {
            self.upsert_hot_item_from_storage(id)?;
        }
        self.apply_effects(MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT)?;
        Ok(final_tags)
    }

    pub fn delete_item(&mut self, id: ClipItemId) -> Result<(), ClipboardXError> {
        let was_top_pinned = self
            .hot_index
            .get_summary(id)
            .map(|s| s.is_top_pinned())
            .or_else(|| {
                self.store
                    .clips()
                    .get_item(id)
                    .ok()
                    .map(|it| it.summary.is_top_pinned())
            })
            .unwrap_or(false);
        self.store.clips().delete_item(id)?;
        let _ = self.hot_index.remove(id);
        self.borrow_tracker.forget_item(id);
        let mut effects = MutationEffects::TOTAL_COUNT
            | MutationEffects::TAGS_AND_EVICTION
            | MutationEffects::SNAPSHOT;
        if was_top_pinned {
            effects = effects | MutationEffects::PIN_ORDERS;
        }
        self.apply_effects(effects)
    }

    pub fn restore_deleted_item(
        &mut self,
        snapshot: &DeletedClipSnapshot,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        let restored = clip_ops::restore_deleted_item(&self.store, snapshot)?;
        if let Some(id) = restored {
            self.upsert_hot_item_from_storage(id)?;
            let mut effects = MutationEffects::TOTAL_COUNT
                | MutationEffects::TAGS_AND_EVICTION
                | MutationEffects::SNAPSHOT;
            if snapshot.item.summary.pin_order.is_some() {
                effects = effects | MutationEffects::PIN_ORDERS;
            }
            self.apply_effects(effects)?;
        }
        Ok(restored)
    }

    /// Captures bounded undo snapshots, deletes `ids` atomically in a single transaction,
    /// synchronizes [`HotIndex`], and publishes at most one [`RenderSnapshot`].
    pub fn delete_items_batch(
        &mut self,
        ids: &[ClipItemId],
        undo_budget: Option<UndoCaptureBudget>,
    ) -> Result<(usize, Vec<DeletedClipSnapshot>), ClipboardXError> {
        if ids.is_empty() {
            return Ok((0, Vec::new()));
        }
        let snapshots = undo_budget
            .map(|b| clip_ops::capture_items_for_undo_bounded(&self.store, ids, b))
            .unwrap_or_default();
        let was_complete = self.hot_index.is_complete_mirror();
        let any_top_pinned = ids.iter().any(|&id| {
            self.hot_index
                .get_summary(id)
                .is_some_and(|s| s.is_top_pinned())
        }) || snapshots.iter().any(|s| s.item.summary.is_top_pinned());

        let deleted = self.store.clips().delete_items_batch(ids)?;
        if deleted > 0 {
            self.hot_index.remove_many(ids);
            for &id in ids {
                self.borrow_tracker.forget_item(id);
            }
            let mut effects = MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT;
            if !was_complete && self.hot_index.len() < self.hot_index.soft_cap() {
                effects = effects | MutationEffects::HOT_RELOAD;
            } else {
                effects = effects | MutationEffects::TOTAL_COUNT;
                if any_top_pinned {
                    effects = effects | MutationEffects::PIN_ORDERS;
                }
            }
            if let Err(err) = self.apply_effects(effects) {
                tracing::warn!(
                    error = %err,
                    deleted,
                    undo_snapshots = snapshots.len(),
                    "post-delete cache refresh failed after committed deletion; preserving undo snapshots"
                );
                self.snapshot_dirty = true;
                let _ = self.publish_snapshot();
            }
        }
        Ok((deleted, snapshots))
    }

    /// Restores a batch of deleted clip snapshots and publishes a single [`RenderSnapshot`] update.
    pub fn restore_deleted_items_batch(
        &mut self,
        snapshots: &[DeletedClipSnapshot],
    ) -> Result<(usize, Option<ClipItemId>), ClipboardXError> {
        let mut restored_first = None;
        let mut restored_count = 0usize;
        let mut any_top_pinned = false;
        let mut failure: Option<ClipboardXError> = None;
        for snap in snapshots {
            match clip_ops::restore_deleted_item(&self.store, snap) {
                Ok(Some(id)) => {
                    restored_count += 1;
                    if restored_first.is_none() {
                        restored_first = Some(id);
                    }
                    any_top_pinned |= snap.item.summary.pin_order.is_some();
                    if let Err(err) = self.upsert_hot_item_from_storage(id) {
                        // Keep iterating so already-restored rows stay consistent with SQLite;
                        // the full effect refresh below reconciles the hot index and snapshot.
                        failure.get_or_insert(err);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    // A later snapshot failed after earlier rows were already committed. Record
                    // the error but still refresh derived state for the committed prefix.
                    failure.get_or_insert(err);
                    break;
                }
            }
        }
        if restored_count > 0 {
            let mut effects = MutationEffects::TOTAL_COUNT
                | MutationEffects::TAGS_AND_EVICTION
                | MutationEffects::SNAPSHOT;
            if any_top_pinned {
                effects = effects | MutationEffects::PIN_ORDERS;
            }
            // Partial failures may have skipped per-item hot-index upserts; force a full reload
            // so hot queries and the published snapshot never diverge from committed SQLite rows.
            if failure.is_some() {
                effects = effects | MutationEffects::HOT_RELOAD;
            }
            if let Err(refresh_err) = self.apply_effects(effects) {
                tracing::warn!(
                    error = %refresh_err,
                    restored_count,
                    "post-restore cache refresh failed; snapshot marked dirty"
                );
                self.snapshot_dirty = true;
                let _ = self.publish_snapshot();
            }
        }
        match failure {
            Some(err) => Err(err),
            None => Ok((restored_count, restored_first)),
        }
    }

    pub fn clear_unprotected(&mut self) -> Result<usize, ClipboardXError> {
        let was_complete = self.hot_index.is_complete_mirror();
        let deleted = self.store.retention().clear_unprotected()?;
        self.borrow_tracker.reset();
        let effects = if was_complete {
            self.hot_index.clear_unprotected();
            seed_borrow_tracker_from_hot_index(&mut self.borrow_tracker, &self.hot_index);
            MutationEffects::TOTAL_COUNT
                | MutationEffects::TAGS_AND_EVICTION
                | MutationEffects::SNAPSHOT
        } else {
            MutationEffects::HOT_RELOAD
                | MutationEffects::TAGS_AND_EVICTION
                | MutationEffects::SNAPSHOT
        };
        self.apply_effects(effects)?;
        Ok(deleted)
    }

    pub fn purge_expired_otp(&mut self) -> Result<usize, ClipboardXError> {
        let deleted = clip_ops::purge_expired_otp_at(
            &self.store,
            self.config.portable.auto_expire_otp_seconds,
            current_unix_ms(),
        )?;
        if deleted > 0 {
            if self.daemon_headless {
                self.store.shrink_memory();
                self.notify_daemon_mutation();
            } else {
                self.apply_effects(
                    MutationEffects::HOT_RELOAD
                        | MutationEffects::TAGS_AND_EVICTION
                        | MutationEffects::BACKGROUND_SNAPSHOT,
                )?;
            }
        }
        Ok(deleted)
    }

    pub fn prune_retention(&mut self) -> Result<usize, ClipboardXError> {
        let outcome = self
            .store
            .retention()
            .prune_retention_returning_ids(&self.config.portable.retention, current_unix_ms())?;
        if outcome.affected_count > 0 {
            if self.daemon_headless {
                self.store.shrink_memory();
                self.notify_daemon_mutation();
            } else {
                let mut effects =
                    MutationEffects::TAGS_AND_EVICTION | MutationEffects::BACKGROUND_SNAPSHOT;
                if self.hot_index.is_complete_mirror() {
                    for id in outcome.removed_active_ids {
                        let _ = self.hot_index.remove(id);
                    }
                    effects = effects | MutationEffects::TOTAL_COUNT;
                } else {
                    effects = effects | MutationEffects::HOT_RELOAD;
                }
                self.apply_effects(effects)?;
            }
        }
        Ok(outcome.affected_count)
    }

    pub fn restore_all_pending_eviction(&mut self) -> Result<usize, ClipboardXError> {
        let restored = self
            .store
            .retention()
            .restore_all_pending_eviction(current_unix_ms())?;
        if restored > 0 {
            self.reload_from_storage()?;
        } else {
            self.apply_effects(MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT)?;
        }
        Ok(restored)
    }

    pub fn purge_pending_eviction_now(&mut self) -> Result<usize, ClipboardXError> {
        let purged = self
            .store
            .retention()
            .purge_pending_eviction_now(current_unix_ms())?;
        self.apply_effects(MutationEffects::TAGS_AND_EVICTION | MutationEffects::SNAPSHOT)?;
        Ok(purged)
    }

    pub fn export_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        CbxArchive::export_to_path_with_config(
            path,
            &self.store,
            Some(&self.vault),
            Some(&self.config),
            passphrase,
        )
    }

    pub fn import_cbx(
        &mut self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<(CbxImportStats, Option<PortablePreferences>), ClipboardXError> {
        let vault_opt = self.vault.is_unlocked().then_some(&self.vault);
        let outcome =
            CbxArchive::import_from_path_with_config(path, &self.store, vault_opt, passphrase);
        // The archive importer commits groups/history/vault entries incrementally, so a mid-way
        // failure can leave earlier rows in SQLite. Always reload hot index and snapshots so
        // committed data stays visible and consistent regardless of the import outcome.
        let reload_res = self.reload_from_storage();
        match outcome {
            Ok(stats) => {
                reload_res?;
                Ok(stats)
            }
            Err(err) => Err(err),
        }
    }

    pub fn import_ditto(
        &mut self,
        ditto_db_path: &Path,
    ) -> Result<DittoImportStats, ClipboardXError> {
        let outcome = import_ditto_database(&self.store, ditto_db_path);
        // Always reload hot index and UI snapshots even when migration stopped partway so any
        // already-committed groups or clips remain visible and synchronized with SQLite.
        let reload_res = self.reload_from_storage();
        match outcome {
            Ok(stats) => {
                reload_res?;
                Ok(stats)
            }
            Err(err) => Err(err),
        }
    }
}
