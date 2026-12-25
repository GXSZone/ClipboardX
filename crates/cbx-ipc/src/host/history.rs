//! History, group, tag, vault-entry, archive and maintenance operations.
//!
//! [`HistoryService`] is `Send + Sync` and its calls block until the single writer has applied
//! them, so the UI clones the handle into background jobs for anything that touches storage.
use std::path::Path;
use std::sync::Arc;

use cbx_domain::{
    BatchDeleteCommand, BatchDeleteOutcome, BatchRestoreOutcome, CapturedClipboardEvent,
    CbxExportStats, CbxImportStats, ClipItem, ClipItemId, ClipboardPayload, ClipboardXError,
    CreateTextCommand, CreateVaultEntryCommand, DatasetEpoch, DeleteItemCommand, DeleteItemSummary,
    DeleteVaultEntryCommand, DeletedClipSnapshot, DiskReclaimOutcome, DittoImportRun, FilterTab,
    FirstScreenProjection, GroupId, PinItemCommand, PinMoveDirection, PortablePreferences,
    PrivacyEpoch, ProjectionRevision, QueryOutcome, QueryRequest, RenderSnapshot,
    RestoreDeletedBatchCommand, UndoCaptureBudget, UpdateItemTextCommand, UpdateVaultEntryCommand,
    VaultEntryDraft, VaultEntryId, VaultEpoch, VaultFailureKind, VaultPassphraseChangePlan,
    VaultSecretDetail, ViewFilterState, WriteOutcome,
};

/// Blocking access to the single history writer plus its lock-free render snapshot.
pub trait HistoryService: Send + Sync {
    /// Latest published render snapshot (never blocks).
    fn render_snapshot(&self) -> Arc<RenderSnapshot>;
    /// Bounded first-screen safe projection (`<= 40` rows, `<= 128 KiB`, never blocks).
    fn first_screen_projection(&self) -> Arc<FirstScreenProjection> {
        Arc::new(FirstScreenProjection::default())
    }
    /// Re-checks a retained snapshot reference against live dataset/vault/privacy epochs and
    /// suppression sets without blocking.
    fn sanitize_stale_snapshot(&self, stale: &Arc<RenderSnapshot>) -> Arc<RenderSnapshot> {
        Arc::clone(stale)
    }
    /// Returns live `(dataset_epoch, vault_epoch, privacy_epoch)` without blocking.
    fn live_epochs(&self) -> (DatasetEpoch, VaultEpoch, PrivacyEpoch) {
        let snap = self.render_snapshot();
        (snap.dataset_epoch, snap.vault_epoch, snap.privacy_epoch)
    }
    /// Checks whether a clip item read/paste action stamped with `(dataset, privacy)` is still
    /// authorized by the live revocation gate.
    fn authorize_clip_access(
        &self,
        _id: ClipItemId,
        snap_dataset: DatasetEpoch,
        snap_privacy: PrivacyEpoch,
    ) -> bool {
        let (dataset, _, privacy) = self.live_epochs();
        snap_dataset == dataset && snap_privacy == privacy
    }
    /// Checks whether a vault entry read/autofill action stamped with `(dataset, vault)` is still
    /// authorized by the live revocation gate.
    fn authorize_vault_access(
        &self,
        _id: VaultEntryId,
        snap_dataset: DatasetEpoch,
        snap_vault: VaultEpoch,
    ) -> bool {
        let (dataset, vault, _) = self.live_epochs();
        snap_dataset == dataset && snap_vault == vault
    }
    /// Executes an explicit query request and returns a terminal [`QueryOutcome`].
    fn execute_query(&self, request: QueryRequest) -> QueryOutcome;
    /// Updates the filter that drives the published snapshot.
    fn set_filter(&self, filter: ViewFilterState) -> Result<(), ClipboardXError>;
    /// Non-blocking, generation-coalesced visibility notification for the engine.
    fn set_ui_visible(&self, visible: bool);
    /// Waits until every previously queued mutation is applied.
    fn sync_barrier(&self) -> Result<(), ClipboardXError>;
    /// Stops the writer; used right before the process exits or relaunches.
    fn shutdown(&self);

    /// Full item with its cold fields.
    fn load_cold_clip(&self, id: ClipItemId) -> Result<ClipItem, ClipboardXError>;
    /// Payload to write to the clipboard for `id`.
    fn load_paste_payload(
        &self,
        id: ClipItemId,
        plain_text_only: bool,
    ) -> Result<ClipboardPayload, ClipboardXError>;
    /// PNG bytes of a stored image blob.
    fn load_blob_png(&self, blob_ref: String) -> Result<Vec<u8>, ClipboardXError>;
    /// Stores a captured clipboard event; returns the new or merged item id.
    fn ingest_event(
        &self,
        event: CapturedClipboardEvent,
    ) -> Result<Option<ClipItemId>, ClipboardXError>;
    /// Creates a text item.
    fn create_text_item(
        &self,
        text: String,
        alias: String,
        group_id: Option<GroupId>,
    ) -> Result<ClipItemId, ClipboardXError>;
    /// Position of `id` in the full timeline of `tab`, for jump-to-item.
    fn locate_clip_timeline_index(
        &self,
        id: ClipItemId,
        tab: FilterTab,
    ) -> Result<Option<usize>, ClipboardXError>;
    /// Ids matching `filter` that are neither pinned nor favorited.
    fn query_unprotected_ids_for_filter(
        &self,
        filter: ViewFilterState,
    ) -> Result<Vec<ClipItemId>, ClipboardXError>;
    /// Undo snapshot for `id`, skipping blobs larger than `max_blob_bytes`.
    fn capture_undo_snapshot(
        &self,
        id: ClipItemId,
        max_blob_bytes: usize,
    ) -> Result<Option<DeletedClipSnapshot>, ClipboardXError>;
    /// Deletes one item under the explicit five-state [`WriteOutcome`] receipt contract.
    fn execute_delete_item(&self, cmd: DeleteItemCommand) -> WriteOutcome<DeleteItemSummary>;
    /// Creates a manual text clip under the five-state [`WriteOutcome`] receipt contract.
    fn execute_create_text(&self, cmd: CreateTextCommand) -> WriteOutcome<ClipItemId>;
    /// Updates a clip's text under the five-state [`WriteOutcome`] receipt contract.
    fn execute_update_item_text(&self, cmd: UpdateItemTextCommand) -> WriteOutcome<ClipItemId>;
    /// Pins or unpins a clip under the five-state [`WriteOutcome`] receipt contract.
    fn execute_pin_item(&self, cmd: PinItemCommand) -> WriteOutcome<Option<i64>>;
    /// Atomically deletes a batch of clips under the five-state [`WriteOutcome`] receipt contract.
    fn execute_delete_items_batch(
        &self,
        cmd: BatchDeleteCommand,
    ) -> WriteOutcome<BatchDeleteOutcome>;
    /// Restores a deleted batch under [`WriteOutcome`], rejecting stale/conflicting undo.
    fn execute_restore_deleted_batch(
        &self,
        cmd: RestoreDeletedBatchCommand,
    ) -> WriteOutcome<BatchRestoreOutcome>;
    /// Creates a vault entry under [`WriteOutcome`] with dataset & vault epoch checks.
    fn execute_create_vault_entry(
        &self,
        cmd: CreateVaultEntryCommand,
    ) -> WriteOutcome<VaultEntryId>;
    /// Updates a vault entry under [`WriteOutcome`] with dataset & vault epoch checks.
    fn execute_update_vault_entry(&self, cmd: UpdateVaultEntryCommand) -> WriteOutcome<()>;
    /// Deletes a vault entry under [`WriteOutcome`] with dataset & vault epoch checks.
    fn execute_delete_vault_entry(&self, cmd: DeleteVaultEntryCommand) -> WriteOutcome<()>;
    /// Rebuilds derived read projections from authoritative SQLite state without replaying writes.
    fn rebuild_projections(&self) -> Result<ProjectionRevision, ClipboardXError>;
    /// Deletes items, capturing undo snapshots within `undo_budget`.
    fn delete_items_batch(
        &self,
        ids: Vec<ClipItemId>,
        undo_budget: Option<UndoCaptureBudget>,
    ) -> Result<BatchDeleteOutcome, ClipboardXError>;
    /// Restores items deleted by [`HistoryService::delete_items_batch`].
    fn restore_deleted_items_batch(
        &self,
        snapshots: Vec<DeletedClipSnapshot>,
    ) -> Result<BatchRestoreOutcome, ClipboardXError>;
    /// Pins `id`; returns its pin rank.
    fn pin_item(&self, id: ClipItemId) -> Result<i64, ClipboardXError>;
    /// Unpins `id`; returns whether it was pinned.
    fn unpin_item(&self, id: ClipItemId) -> Result<bool, ClipboardXError>;
    /// Reorders a pinned item; returns its new rank when it moved.
    fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, ClipboardXError>;
    /// Moves a pinned item to `target_index`; returns its new rank when it moved.
    fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, ClipboardXError>;
    /// Toggles the favorite flag; returns the new state.
    fn toggle_favorite(&self, id: ClipItemId) -> Result<bool, ClipboardXError>;
    /// Sets the display alias.
    fn update_alias(&self, id: ClipItemId, alias: String) -> Result<(), ClipboardXError>;
    /// Sets or clears derived text (OCR result or user edit).
    fn set_derived_text(
        &self,
        id: ClipItemId,
        derived_text: Option<String>,
    ) -> Result<(), ClipboardXError>;
    /// Adds one tag; returns the item's tags.
    fn add_item_tag(&self, id: ClipItemId, tag: String) -> Result<Vec<String>, ClipboardXError>;
    /// Adds tags; returns the item's tags.
    fn add_item_tags(
        &self,
        id: ClipItemId,
        tags: Vec<String>,
    ) -> Result<Vec<String>, ClipboardXError>;
    /// Removes one tag; returns the item's tags.
    fn remove_item_tag(&self, id: ClipItemId, tag: String) -> Result<Vec<String>, ClipboardXError>;

    /// Creates a group.
    fn create_group(&self, name: String) -> Result<GroupId, ClipboardXError>;
    /// Renames a group; returns the stored name.
    fn rename_group(&self, id: GroupId, new_name: String) -> Result<String, ClipboardXError>;
    /// Deletes a group.
    fn delete_group(&self, id: GroupId) -> Result<(), ClipboardXError>;
    /// Moves one item into a group, or out of all groups.
    fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), ClipboardXError>;
    /// Moves items into a group; returns how many moved.
    fn assign_group_batch(
        &self,
        ids: Vec<ClipItemId>,
        group_id: Option<GroupId>,
    ) -> Result<usize, ClipboardXError>;

    /// Decrypted vault entry for display, editing, copy or autofill.
    fn load_vault_secret(&self, id: VaultEntryId) -> Result<VaultSecretDetail, ClipboardXError>;
    /// Decrypted vault entry for a passive preview that must not extend the unlock session.
    fn load_vault_secret_passive(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, ClipboardXError>;
    /// Initializes the vault with a passphrase, optionally trusting this device.
    fn init_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError>;
    /// Trusts this device for keyring unlock while the vault is unlocked.
    fn enable_vault_trusted_while_unlocked(&self) -> Result<(), ClipboardXError>;
    /// Creates a vault entry.
    fn create_vault_entry(&self, draft: VaultEntryDraft) -> Result<VaultEntryId, ClipboardXError>;
    /// Replaces a vault entry.
    fn update_vault_entry(
        &self,
        id: VaultEntryId,
        draft: VaultEntryDraft,
    ) -> Result<(), ClipboardXError>;
    /// Deletes a vault entry.
    fn delete_vault_entry(&self, id: VaultEntryId) -> Result<(), ClipboardXError>;
    /// Toggles auto-submit after autofill; returns the new state.
    fn toggle_vault_auto_submit(&self, id: VaultEntryId) -> Result<bool, ClipboardXError>;
    /// Locks the vault everywhere.
    fn lock_vault(&self) -> Result<(), ClipboardXError>;
    /// Rotates, attaches or initializes the vault passphrase according to `plan`.
    fn apply_vault_passphrase_change(
        &self,
        plan: VaultPassphraseChangePlan,
        current: &[u8],
        next: &[u8],
    ) -> Result<(), VaultFailureKind>;
    /// Forgets the OS-keyring-trusted unlock for this session.
    fn clear_vault_trusted_cache(&self) -> Result<(), ClipboardXError>;

    /// Writes an encrypted `.cbx` archive.
    fn export_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError>;
    /// Imports a `.cbx` archive; also returns portable preferences found in it.
    fn import_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<(CbxImportStats, Option<PortablePreferences>), ClipboardXError>;
    /// Opens a Ditto database for an incremental import driven step by step by the caller.
    fn begin_ditto_import(&self, path: &Path) -> Result<Box<dyn DittoImportRun>, ClipboardXError>;

    /// Applies the retention policy; returns how many items it removed.
    fn prune_retention(&self) -> Result<usize, ClipboardXError>;
    /// Checkpoints the WAL and returns freed space.
    fn reclaim_disk_space(&self) -> Result<DiskReclaimOutcome, ClipboardXError>;
    /// Deletes all unpinned, unfavorited items; returns how many.
    fn clear_unprotected(&self) -> Result<usize, ClipboardXError>;
    /// Restores every item waiting in the eviction pool; returns how many.
    fn restore_all_pending_eviction(&self) -> Result<usize, ClipboardXError>;
    /// Permanently deletes the eviction pool now; returns how many.
    fn purge_pending_eviction_now(&self) -> Result<usize, ClipboardXError>;
}
