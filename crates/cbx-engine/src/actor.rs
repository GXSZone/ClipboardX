//! Background channel actor ([`CoreEngineActor`]) and serialized command protocol
//! ([`EngineCommand`]) decoupling UI threads from SQLite locks.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cbx_model::{
    AppConfig, CapturedClipboardEvent, ClipItemId, ClipboardPayload, ClipboardWriteBatch,
    ClipboardXError, ColdClipDetail, FilterTab, GroupId, OsKind, PinMoveDirection, StorageError,
    VaultEntryDraft, VaultEntryId, VaultSecretDetail,
};
use cbx_sync::{LanReceivedItem, SyncRunReport};
use crossbeam_channel::{Receiver, Sender};
use zeroize::Zeroizing;

use crate::archive::{CbxExportStats, CbxImportStats};
use crate::ditto::DittoImportStats;
pub use crate::engine::{CoreEngine, DEFAULT_SNAPSHOT_QUERY_LIMIT, EngineWakeup, ViewFilterState};
use crate::service::DeletedClipSnapshot;
use crate::snapshot::{RenderSnapshot, SnapshotReadHandle};

pub type BatchDeleteOutcome = (usize, Vec<DeletedClipSnapshot>);
pub type BatchRestoreOutcome = (usize, Option<ClipItemId>);

/// Serialized command protocol processed sequentially by [`CoreEngineActor`].
pub enum EngineCommand {
    IngestEvent {
        event: CapturedClipboardEvent,
        reply: Option<Sender<Result<Option<ClipItemId>, ClipboardXError>>>,
    },
    SetFilter(ViewFilterState),
    SetActiveTab(FilterTab),
    SetActiveGroup(Option<GroupId>),
    SetSearchQuery(String),
    SetActiveApp(Option<String>),
    ToggleFavorite {
        id: ClipItemId,
        reply: Option<Sender<Result<bool, ClipboardXError>>>,
    },
    PinItem {
        id: ClipItemId,
        reply: Option<Sender<Result<i64, ClipboardXError>>>,
    },
    UnpinItem {
        id: ClipItemId,
        reply: Option<Sender<Result<bool, ClipboardXError>>>,
    },
    MovePinnedItem {
        id: ClipItemId,
        direction: PinMoveDirection,
        reply: Option<Sender<Result<Option<i64>, ClipboardXError>>>,
    },
    MovePinnedTo {
        id: ClipItemId,
        target_index: usize,
        reply: Option<Sender<Result<Option<i64>, ClipboardXError>>>,
    },
    RecordPasteUsage {
        id: ClipItemId,
        target_app_name: Option<String>,
        move_to_top: bool,
        reply: Option<Sender<Result<bool, ClipboardXError>>>,
    },
    UpdateAlias {
        id: ClipItemId,
        alias: String,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    SetDerivedText {
        id: ClipItemId,
        derived_text: Option<String>,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    UpdateOcrText {
        id: ClipItemId,
        ocr_text: String,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    CreateTextItem {
        text: String,
        alias: String,
        group_id: Option<GroupId>,
        reply: Option<Sender<Result<ClipItemId, ClipboardXError>>>,
    },
    UpdateItemText {
        id: ClipItemId,
        new_text: String,
        reply: Option<Sender<Result<ClipItemId, ClipboardXError>>>,
    },
    CreateGroup {
        name: String,
        reply: Option<Sender<Result<GroupId, ClipboardXError>>>,
    },
    DeleteGroup {
        id: GroupId,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    AssignGroup {
        item_id: ClipItemId,
        group_id: Option<GroupId>,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    AssignGroupBatch {
        ids: Vec<ClipItemId>,
        group_id: Option<GroupId>,
        reply: Option<Sender<Result<usize, ClipboardXError>>>,
    },
    AddItemTag {
        id: ClipItemId,
        tag: String,
        reply: Option<Sender<Result<Vec<String>, ClipboardXError>>>,
    },
    RemoveItemTag {
        id: ClipItemId,
        tag: String,
        reply: Option<Sender<Result<Vec<String>, ClipboardXError>>>,
    },
    SetItemTags {
        id: ClipItemId,
        tags: Vec<String>,
        reply: Option<Sender<Result<Vec<String>, ClipboardXError>>>,
    },
    DeleteItem {
        id: ClipItemId,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    DeleteItemsBatch {
        ids: Vec<ClipItemId>,
        undo_budget: Option<crate::service::UndoCaptureBudget>,
        reply: Option<Sender<Result<BatchDeleteOutcome, ClipboardXError>>>,
    },
    RestoreDeletedItem {
        snapshot: Box<DeletedClipSnapshot>,
        reply: Option<Sender<Result<Option<ClipItemId>, ClipboardXError>>>,
    },
    RestoreDeletedItemsBatch {
        snapshots: Vec<DeletedClipSnapshot>,
        reply: Option<Sender<Result<BatchRestoreOutcome, ClipboardXError>>>,
    },
    ClearUnpinned {
        reply: Option<Sender<Result<usize, ClipboardXError>>>,
    },
    UpdateConfig(Box<AppConfig>),
    PurgeExpiredOtp {
        reply: Option<Sender<Result<usize, ClipboardXError>>>,
    },
    PruneRetention {
        reply: Option<Sender<Result<usize, ClipboardXError>>>,
    },
    RestoreAllPendingEviction {
        reply: Option<Sender<Result<usize, ClipboardXError>>>,
    },
    PurgePendingEvictionNow {
        reply: Option<Sender<Result<usize, ClipboardXError>>>,
    },
    ShrinkMemory,
    ExpandHotIndex(usize),
    SetUiVisible {
        visible: bool,
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    ReloadFromStorage {
        reply: Option<Sender<Result<(), ClipboardXError>>>,
    },
    ReloadFromStorageIfChanged {
        reply: Option<Sender<Result<bool, ClipboardXError>>>,
    },
    ExportVaultDek {
        reply: Sender<Option<Zeroizing<[u8; 32]>>>,
    },
    RestoreVaultDek {
        dek: Zeroizing<[u8; 32]>,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    TryUnlockVaultTrusted {
        reply: Sender<Result<bool, ClipboardXError>>,
    },
    InitVaultWithPassphrase {
        passphrase: Zeroizing<Vec<u8>>,
        cache_trusted: bool,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    UnlockVaultWithPassphrase {
        passphrase: Zeroizing<Vec<u8>>,
        cache_trusted: bool,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    LockVault,
    ExpireVaultIfTimedOut {
        reply: Sender<Result<bool, ClipboardXError>>,
    },
    ResetVault {
        reply: Sender<Result<(), ClipboardXError>>,
    },
    ChangeVaultPassphrase {
        current: Zeroizing<Vec<u8>>,
        next: Zeroizing<Vec<u8>>,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    AttachVaultPassphraseWhileUnlocked {
        next: Zeroizing<Vec<u8>>,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    EnableVaultTrustedWhileUnlocked {
        reply: Sender<Result<(), ClipboardXError>>,
    },
    ClearVaultTrustedCache {
        reply: Sender<Result<(), ClipboardXError>>,
    },
    CreateVaultEntry {
        draft: VaultEntryDraft,
        reply: Sender<Result<VaultEntryId, ClipboardXError>>,
    },
    UpdateVaultEntry {
        id: VaultEntryId,
        draft: VaultEntryDraft,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    ToggleVaultAutoSubmit {
        id: VaultEntryId,
        reply: Sender<Result<bool, ClipboardXError>>,
    },
    DeleteVaultEntry {
        id: VaultEntryId,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    LoadColdClip {
        id: ClipItemId,
        reply: Sender<Result<ColdClipDetail, ClipboardXError>>,
    },
    LoadPastePayload {
        id: ClipItemId,
        plain_text_only: bool,
        reply: Sender<Result<ClipboardPayload, ClipboardXError>>,
    },
    LoadWriteBatch {
        id: ClipItemId,
        force_plain: bool,
        target_os: Option<OsKind>,
        reply: Sender<Result<ClipboardWriteBatch, ClipboardXError>>,
    },
    CaptureUndoSnapshot {
        id: ClipItemId,
        max_blob_bytes: usize,
        reply: Sender<Result<DeletedClipSnapshot, ClipboardXError>>,
    },
    LoadVaultSecret {
        id: VaultEntryId,
        reply: Sender<Result<VaultSecretDetail, ClipboardXError>>,
    },
    LoadVaultSecretPassive {
        id: VaultEntryId,
        reply: Sender<Result<VaultSecretDetail, ClipboardXError>>,
    },
    LoadBlobPng {
        blob_ref: String,
        reply: Sender<Result<Vec<u8>, ClipboardXError>>,
    },
    LoadMergedPlainText {
        ids: Vec<ClipItemId>,
        separator: String,
        reply: Sender<Result<String, ClipboardXError>>,
    },
    ReclaimDiskSpace {
        reply: Sender<Result<(), ClipboardXError>>,
    },
    CasThumbBytes {
        reply: Sender<u64>,
    },
    CheckpointWalPassive {
        reply: Option<Sender<()>>,
    },
    CheckpointWalTruncate {
        reply: Option<Sender<()>>,
    },
    ExportCbx {
        path: PathBuf,
        passphrase: Option<Zeroizing<Vec<u8>>>,
        reply: Sender<Result<CbxExportStats, ClipboardXError>>,
    },
    ImportCbx {
        path: PathBuf,
        passphrase: Option<Zeroizing<Vec<u8>>>,
        reply: Sender<Result<(CbxImportStats, Option<AppConfig>), ClipboardXError>>,
    },
    ImportDitto {
        path: PathBuf,
        reply: Sender<Result<DittoImportStats, ClipboardXError>>,
    },
    TestWebDavConnection {
        endpoint_url: String,
        username: String,
        password: Zeroizing<String>,
        remote_dir: String,
        reply: Sender<Result<(), ClipboardXError>>,
    },
    SyncWebDavNow {
        endpoint_url: String,
        username: String,
        password: Zeroizing<String>,
        remote_dir: String,
        e2ee_passphrase: Zeroizing<Vec<u8>>,
        reply: Sender<Result<SyncRunReport, ClipboardXError>>,
    },
    IngestLanDropItem {
        item: LanReceivedItem,
        reply: Sender<Result<Option<ClipItemId>, ClipboardXError>>,
    },
    Shutdown,
}

/// Background single-writer engine actor handle keeping UI threads completely decoupled
/// from SQLite locks while offering lock-free [`SnapshotReadHandle`] reads and typed RPC helpers.
#[derive(Clone)]
pub struct CoreEngineActor {
    tx: Sender<EngineCommand>,
    snapshot: SnapshotReadHandle,
    worker: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl CoreEngineActor {
    /// Spawns a dedicated background worker thread owning `engine`.
    pub fn spawn(engine: CoreEngine) -> Result<Self, ClipboardXError> {
        let snapshot = engine.snapshot_handle();
        let (tx, rx) = crossbeam_channel::unbounded();
        let handle = thread::Builder::new()
            .name("cbx-core-engine".to_owned())
            .spawn(move || run_actor_loop(engine, rx))
            .map_err(|err| {
                ClipboardXError::Storage(StorageError::Database(format!(
                    "spawn CoreEngineActor thread failed: {err}"
                )))
            })?;
        Ok(Self {
            tx,
            snapshot,
            worker: Arc::new(Mutex::new(Some(handle))),
        })
    }

    /// Returns a wait-free [`SnapshotReadHandle`] for UI rendering.
    pub fn snapshot_handle(&self) -> SnapshotReadHandle {
        self.snapshot.clone()
    }

    /// Loads the latest immutable [`RenderSnapshot`] without blocking on the actor thread.
    pub fn current_snapshot(&self) -> Arc<RenderSnapshot> {
        self.snapshot.load_full()
    }

    /// Returns a raw command sender for asynchronous fire-and-forget dispatch.
    pub fn command_sender(&self) -> Sender<EngineCommand> {
        self.tx.clone()
    }

    /// Enqueues an [`EngineCommand`] asynchronously without blocking for completion.
    pub fn send(&self, cmd: EngineCommand) -> Result<(), ClipboardXError> {
        self.tx.send(cmd).map_err(|_| actor_closed_error())
    }

    pub fn ingest_event(
        &self,
        event: CapturedClipboardEvent,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        self.request(|reply| EngineCommand::IngestEvent {
            event,
            reply: Some(reply),
        })
    }

    pub fn set_filter(&self, filter: ViewFilterState) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::SetFilter(filter))
    }

    pub fn set_active_tab(&self, tab: FilterTab) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::SetActiveTab(tab))
    }

    pub fn set_active_group(&self, group_id: Option<GroupId>) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::SetActiveGroup(group_id))
    }

    pub fn set_search_query(&self, query: impl Into<String>) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::SetSearchQuery(query.into()))
    }

    pub fn set_active_app(&self, app: Option<String>) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::SetActiveApp(app))
    }

    pub fn toggle_favorite(&self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::ToggleFavorite {
            id,
            reply: Some(reply),
        })
    }

    pub fn pin_item(&self, id: ClipItemId) -> Result<i64, ClipboardXError> {
        self.request(|reply| EngineCommand::PinItem {
            id,
            reply: Some(reply),
        })
    }

    pub fn unpin_item(&self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::UnpinItem {
            id,
            reply: Some(reply),
        })
    }

    pub fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, ClipboardXError> {
        self.request(|reply| EngineCommand::MovePinnedItem {
            id,
            direction,
            reply: Some(reply),
        })
    }

    pub fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, ClipboardXError> {
        self.request(|reply| EngineCommand::MovePinnedTo {
            id,
            target_index,
            reply: Some(reply),
        })
    }

    pub fn record_paste_usage(
        &self,
        id: ClipItemId,
        target_app_name: Option<String>,
        move_to_top: bool,
    ) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::RecordPasteUsage {
            id,
            target_app_name,
            move_to_top,
            reply: Some(reply),
        })
    }

    pub fn update_alias(
        &self,
        id: ClipItemId,
        alias: impl Into<String>,
    ) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::UpdateAlias {
            id,
            alias: alias.into(),
            reply: Some(reply),
        })
    }

    pub fn update_ocr_text(
        &self,
        id: ClipItemId,
        ocr_text: impl Into<String>,
    ) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::UpdateOcrText {
            id,
            ocr_text: ocr_text.into(),
            reply: Some(reply),
        })
    }

    pub fn create_text_item(
        &self,
        text: impl Into<String>,
        alias: impl Into<String>,
        group_id: Option<GroupId>,
    ) -> Result<ClipItemId, ClipboardXError> {
        self.request(|reply| EngineCommand::CreateTextItem {
            text: text.into(),
            alias: alias.into(),
            group_id,
            reply: Some(reply),
        })
    }

    pub fn update_item_text(
        &self,
        id: ClipItemId,
        new_text: impl Into<String>,
    ) -> Result<ClipItemId, ClipboardXError> {
        self.request(|reply| EngineCommand::UpdateItemText {
            id,
            new_text: new_text.into(),
            reply: Some(reply),
        })
    }

    pub fn create_group(&self, name: impl Into<String>) -> Result<GroupId, ClipboardXError> {
        self.request(|reply| EngineCommand::CreateGroup {
            name: name.into(),
            reply: Some(reply),
        })
    }

    pub fn delete_group(&self, id: GroupId) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::DeleteGroup {
            id,
            reply: Some(reply),
        })
    }

    pub fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::AssignGroup {
            item_id,
            group_id,
            reply: Some(reply),
        })
    }

    pub fn assign_group_batch(
        &self,
        ids: Vec<ClipItemId>,
        group_id: Option<GroupId>,
    ) -> Result<usize, ClipboardXError> {
        self.request(|reply| EngineCommand::AssignGroupBatch {
            ids,
            group_id,
            reply: Some(reply),
        })
    }

    pub fn add_item_tag(
        &self,
        id: ClipItemId,
        tag: impl Into<String>,
    ) -> Result<Vec<String>, ClipboardXError> {
        self.request(|reply| EngineCommand::AddItemTag {
            id,
            tag: tag.into(),
            reply: Some(reply),
        })
    }

    pub fn remove_item_tag(
        &self,
        id: ClipItemId,
        tag: impl Into<String>,
    ) -> Result<Vec<String>, ClipboardXError> {
        self.request(|reply| EngineCommand::RemoveItemTag {
            id,
            tag: tag.into(),
            reply: Some(reply),
        })
    }

    pub fn set_item_tags(
        &self,
        id: ClipItemId,
        tags: Vec<String>,
    ) -> Result<Vec<String>, ClipboardXError> {
        self.request(|reply| EngineCommand::SetItemTags {
            id,
            tags,
            reply: Some(reply),
        })
    }

    pub fn delete_item(&self, id: ClipItemId) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::DeleteItem {
            id,
            reply: Some(reply),
        })
    }

    pub fn delete_items_batch(
        &self,
        ids: Vec<ClipItemId>,
        undo_budget: Option<crate::service::UndoCaptureBudget>,
    ) -> Result<(usize, Vec<DeletedClipSnapshot>), ClipboardXError> {
        self.request(|reply| EngineCommand::DeleteItemsBatch {
            ids,
            undo_budget,
            reply: Some(reply),
        })
    }

    pub fn restore_deleted_item(
        &self,
        snapshot: DeletedClipSnapshot,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        self.request(|reply| EngineCommand::RestoreDeletedItem {
            snapshot: Box::new(snapshot),
            reply: Some(reply),
        })
    }

    pub fn restore_deleted_items_batch(
        &self,
        snapshots: Vec<DeletedClipSnapshot>,
    ) -> Result<(usize, Option<ClipItemId>), ClipboardXError> {
        self.request(|reply| EngineCommand::RestoreDeletedItemsBatch {
            snapshots,
            reply: Some(reply),
        })
    }

    pub fn clear_unpinned(&self) -> Result<usize, ClipboardXError> {
        self.request(|reply| EngineCommand::ClearUnpinned { reply: Some(reply) })
    }

    pub fn update_config(&self, config: AppConfig) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::UpdateConfig(Box::new(config)))
    }

    pub fn purge_expired_otp(&self) -> Result<usize, ClipboardXError> {
        self.request(|reply| EngineCommand::PurgeExpiredOtp { reply: Some(reply) })
    }

    pub fn prune_retention(&self) -> Result<usize, ClipboardXError> {
        self.request(|reply| EngineCommand::PruneRetention { reply: Some(reply) })
    }

    pub fn restore_all_pending_eviction(&self) -> Result<usize, ClipboardXError> {
        self.request(|reply| EngineCommand::RestoreAllPendingEviction { reply: Some(reply) })
    }

    pub fn purge_pending_eviction_now(&self) -> Result<usize, ClipboardXError> {
        self.request(|reply| EngineCommand::PurgePendingEvictionNow { reply: Some(reply) })
    }

    pub fn shrink_memory(&self) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::ShrinkMemory)
    }

    pub fn expand_hot_index(&self, soft_cap: usize) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::ExpandHotIndex(soft_cap))
    }

    /// Updates UI panel visibility so background captures skip snapshot materialization while
    /// hidden and materialize synchronously once when the panel opens.
    pub fn set_ui_visible(&self, visible: bool) {
        if visible {
            let _ = self.request(|reply| EngineCommand::SetUiVisible {
                visible: true,
                reply: Some(reply),
            });
        } else {
            let _ = self.send(EngineCommand::SetUiVisible {
                visible: false,
                reply: None,
            });
        }
    }

    pub fn export_vault_dek(&self) -> Result<Option<Zeroizing<[u8; 32]>>, ClipboardXError> {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send(EngineCommand::ExportVaultDek { reply: tx })?;
        rx.recv().map_err(|_| {
            ClipboardXError::Storage(StorageError::Database(
                "engine actor disconnected".to_owned(),
            ))
        })
    }

    pub fn restore_vault_dek(&self, dek: Zeroizing<[u8; 32]>) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::RestoreVaultDek { dek, reply })
    }

    pub fn reload_from_storage(&self) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::ReloadFromStorage { reply: Some(reply) })
    }

    /// Reloads hot state only when `PRAGMA data_version` changed due to an external connection.
    pub fn reload_from_storage_if_changed(&self) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::ReloadFromStorageIfChanged { reply: Some(reply) })
    }

    pub fn try_unlock_vault_trusted(&self) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::TryUnlockVaultTrusted { reply })
    }

    pub fn init_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        let secret = Zeroizing::new(passphrase.to_vec());
        self.request(|reply| EngineCommand::InitVaultWithPassphrase {
            passphrase: secret,
            cache_trusted,
            reply,
        })
    }

    pub fn unlock_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        let secret = Zeroizing::new(passphrase.to_vec());
        self.request(|reply| EngineCommand::UnlockVaultWithPassphrase {
            passphrase: secret,
            cache_trusted,
            reply,
        })
    }

    pub fn lock_vault(&self) -> Result<(), ClipboardXError> {
        self.send(EngineCommand::LockVault)
    }

    pub fn reset_vault(&self) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::ResetVault { reply })
    }

    pub fn change_vault_passphrase(
        &self,
        current: &[u8],
        next: &[u8],
    ) -> Result<(), ClipboardXError> {
        let cur = Zeroizing::new(current.to_vec());
        let nxt = Zeroizing::new(next.to_vec());
        self.request(|reply| EngineCommand::ChangeVaultPassphrase {
            current: cur,
            next: nxt,
            reply,
        })
    }

    pub fn attach_vault_passphrase_while_unlocked(
        &self,
        next: &[u8],
    ) -> Result<(), ClipboardXError> {
        let nxt = Zeroizing::new(next.to_vec());
        self.request(|reply| EngineCommand::AttachVaultPassphraseWhileUnlocked { next: nxt, reply })
    }

    pub fn enable_vault_trusted_while_unlocked(&self) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::EnableVaultTrustedWhileUnlocked { reply })
    }

    pub fn clear_vault_trusted_cache(&self) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::ClearVaultTrustedCache { reply })
    }

    pub fn create_vault_entry(
        &self,
        draft: VaultEntryDraft,
    ) -> Result<VaultEntryId, ClipboardXError> {
        self.request(|reply| EngineCommand::CreateVaultEntry { draft, reply })
    }

    pub fn update_vault_entry(
        &self,
        id: VaultEntryId,
        draft: VaultEntryDraft,
    ) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::UpdateVaultEntry { id, draft, reply })
    }

    pub fn toggle_vault_auto_submit(&self, id: VaultEntryId) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::ToggleVaultAutoSubmit { id, reply })
    }

    pub fn delete_vault_entry(&self, id: VaultEntryId) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::DeleteVaultEntry { id, reply })
    }

    pub fn load_cold_clip(&self, id: ClipItemId) -> Result<ColdClipDetail, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadColdClip { id, reply })
    }

    pub fn load_paste_payload(
        &self,
        id: ClipItemId,
        plain_text_only: bool,
    ) -> Result<ClipboardPayload, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadPastePayload {
            id,
            plain_text_only,
            reply,
        })
    }

    pub fn load_write_batch(
        &self,
        id: ClipItemId,
        force_plain: bool,
        target_os: Option<OsKind>,
    ) -> Result<ClipboardWriteBatch, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadWriteBatch {
            id,
            force_plain,
            target_os,
            reply,
        })
    }

    pub fn set_derived_text(
        &self,
        id: ClipItemId,
        derived_text: Option<String>,
    ) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::SetDerivedText {
            id,
            derived_text,
            reply: Some(reply),
        })
    }

    pub fn capture_undo_snapshot(
        &self,
        id: ClipItemId,
        max_blob_bytes: usize,
    ) -> Result<DeletedClipSnapshot, ClipboardXError> {
        self.request(|reply| EngineCommand::CaptureUndoSnapshot {
            id,
            max_blob_bytes,
            reply,
        })
    }

    pub fn load_vault_secret(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadVaultSecret { id, reply })
    }

    pub fn load_vault_secret_passive(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadVaultSecretPassive { id, reply })
    }

    pub fn expire_vault_if_timed_out(&self) -> Result<bool, ClipboardXError> {
        self.request(|reply| EngineCommand::ExpireVaultIfTimedOut { reply })
    }

    pub fn load_blob_png(&self, blob_ref: impl Into<String>) -> Result<Vec<u8>, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadBlobPng {
            blob_ref: blob_ref.into(),
            reply,
        })
    }

    pub fn load_merged_plain_text(
        &self,
        ids: Vec<ClipItemId>,
        separator: impl Into<String>,
    ) -> Result<String, ClipboardXError> {
        self.request(|reply| EngineCommand::LoadMergedPlainText {
            ids,
            separator: separator.into(),
            reply,
        })
    }

    pub fn reclaim_disk_space(&self) -> Result<(), ClipboardXError> {
        self.request(|reply| EngineCommand::ReclaimDiskSpace { reply })
    }

    pub fn cas_thumb_bytes(&self) -> u64 {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if self
            .tx
            .send(EngineCommand::CasThumbBytes { reply: reply_tx })
            .is_err()
        {
            return 0;
        }
        reply_rx.recv().unwrap_or(0)
    }

    pub fn checkpoint_wal_passive(&self) {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if self
            .tx
            .send(EngineCommand::CheckpointWalPassive {
                reply: Some(reply_tx),
            })
            .is_ok()
        {
            let _ = reply_rx.recv();
        }
    }

    /// Requests a synchronous `WAL TRUNCATE` checkpoint on the single-writer actor thread with
    /// a bounded `1500ms` timeout so OS shutdown hooks never block indefinitely.
    pub fn checkpoint_wal_truncate(&self) {
        const SHUTDOWN_WAL_TIMEOUT: Duration = Duration::from_millis(1500);
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if self
            .tx
            .send(EngineCommand::CheckpointWalTruncate {
                reply: Some(reply_tx),
            })
            .is_ok()
        {
            let _ = reply_rx.recv_timeout(SHUTDOWN_WAL_TIMEOUT);
        }
    }

    pub fn export_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        let pass = passphrase.map(|p| Zeroizing::new(p.to_vec()));
        let target = path.to_path_buf();
        self.request(|reply| EngineCommand::ExportCbx {
            path: target,
            passphrase: pass,
            reply,
        })
    }

    pub fn import_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<(CbxImportStats, Option<AppConfig>), ClipboardXError> {
        let pass = passphrase.map(|p| Zeroizing::new(p.to_vec()));
        let target = path.to_path_buf();
        self.request(|reply| EngineCommand::ImportCbx {
            path: target,
            passphrase: pass,
            reply,
        })
    }

    pub fn import_ditto(&self, path: &Path) -> Result<DittoImportStats, ClipboardXError> {
        let target = path.to_path_buf();
        self.request(|reply| EngineCommand::ImportDitto {
            path: target,
            reply,
        })
    }

    /// Signals the background actor thread to flush WAL checkpoints and terminate cleanly.
    pub fn shutdown(&self) {
        let _ = self.tx.send(EngineCommand::Shutdown);
        if let Ok(mut guard) = self.worker.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }

    pub(crate) fn request<T>(
        &self,
        build: impl FnOnce(Sender<Result<T, ClipboardXError>>) -> EngineCommand,
    ) -> Result<T, ClipboardXError> {
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        self.tx
            .send(build(reply_tx))
            .map_err(|_| actor_closed_error())?;
        reply_rx.recv().map_err(|_| actor_closed_error())?
    }
}

fn actor_closed_error() -> ClipboardXError {
    ClipboardXError::Storage(StorageError::Database(
        "CoreEngineActor command channel is closed".to_owned(),
    ))
}

fn send_opt_reply<T>(
    reply: Option<Sender<Result<T, ClipboardXError>>>,
    result: Result<T, ClipboardXError>,
) {
    if let Some(tx) = reply {
        let _ = tx.send(result);
    } else if let Err(err) = result {
        tracing::warn!(error = %err, "CoreEngineActor command failed");
    }
}

fn run_actor_loop(mut engine: CoreEngine, rx: Receiver<EngineCommand>) {
    while let Ok(cmd) = rx.recv() {
        match cmd {
            EngineCommand::IngestEvent { event, reply } => {
                let res = engine.ingest_event(event);
                send_opt_reply(reply, res);
            }
            EngineCommand::SetFilter(filter) => {
                if let Err(err) = engine.set_filter(filter) {
                    tracing::warn!(error = %err, "CoreEngineActor set_filter failed");
                }
            }
            EngineCommand::SetActiveTab(tab) => {
                if let Err(err) = engine.set_active_tab(tab) {
                    tracing::warn!(error = %err, "CoreEngineActor set_active_tab failed");
                }
            }
            EngineCommand::SetActiveGroup(gid) => {
                if let Err(err) = engine.set_active_group(gid) {
                    tracing::warn!(error = %err, "CoreEngineActor set_active_group failed");
                }
            }
            EngineCommand::SetSearchQuery(query) => {
                if let Err(err) = engine.set_search_query(query) {
                    tracing::warn!(error = %err, "CoreEngineActor set_search_query failed");
                }
            }
            EngineCommand::SetActiveApp(app) => {
                if let Err(err) = engine.set_active_app(app) {
                    tracing::warn!(error = %err, "CoreEngineActor set_active_app failed");
                }
            }
            EngineCommand::ToggleFavorite { id, reply } => {
                let res = engine.toggle_favorite(id);
                send_opt_reply(reply, res);
            }
            EngineCommand::PinItem { id, reply } => {
                let res = engine.pin_item(id);
                send_opt_reply(reply, res);
            }
            EngineCommand::UnpinItem { id, reply } => {
                let res = engine.unpin_item(id);
                send_opt_reply(reply, res);
            }
            EngineCommand::MovePinnedItem {
                id,
                direction,
                reply,
            } => {
                let res = engine.move_pinned_item(id, direction);
                send_opt_reply(reply, res);
            }
            EngineCommand::MovePinnedTo {
                id,
                target_index,
                reply,
            } => {
                let res = engine.move_pinned_to(id, target_index);
                send_opt_reply(reply, res);
            }
            EngineCommand::RecordPasteUsage {
                id,
                target_app_name,
                move_to_top,
                reply,
            } => {
                let res = engine.record_paste_usage(id, target_app_name.as_deref(), move_to_top);
                send_opt_reply(reply, res);
            }
            EngineCommand::UpdateAlias { id, alias, reply } => {
                let res = engine.update_alias(id, &alias);
                send_opt_reply(reply, res);
            }
            EngineCommand::SetDerivedText {
                id,
                derived_text,
                reply,
            } => {
                let res = engine.set_derived_text(id, derived_text.as_deref());
                send_opt_reply(reply, res);
            }
            EngineCommand::UpdateOcrText {
                id,
                ocr_text,
                reply,
            } => {
                let res = engine.update_ocr_text(id, &ocr_text);
                send_opt_reply(reply, res);
            }
            EngineCommand::CreateTextItem {
                text,
                alias,
                group_id,
                reply,
            } => {
                let res = engine.create_text_item(&text, &alias, group_id);
                send_opt_reply(reply, res);
            }
            EngineCommand::UpdateItemText {
                id,
                new_text,
                reply,
            } => {
                let res = engine.update_item_text(id, &new_text);
                send_opt_reply(reply, res);
            }
            EngineCommand::CreateGroup { name, reply } => {
                let res = engine.create_group(&name);
                send_opt_reply(reply, res);
            }
            EngineCommand::DeleteGroup { id, reply } => {
                let res = engine.delete_group(id);
                send_opt_reply(reply, res);
            }
            EngineCommand::AssignGroup {
                item_id,
                group_id,
                reply,
            } => {
                let res = engine.assign_group(item_id, group_id);
                send_opt_reply(reply, res);
            }
            EngineCommand::AssignGroupBatch {
                ids,
                group_id,
                reply,
            } => {
                let res = engine.assign_group_batch(&ids, group_id);
                send_opt_reply(reply, res);
            }
            EngineCommand::AddItemTag { id, tag, reply } => {
                let res = engine.add_item_tag(id, &tag);
                send_opt_reply(reply, res);
            }
            EngineCommand::RemoveItemTag { id, tag, reply } => {
                let res = engine.remove_item_tag(id, &tag);
                send_opt_reply(reply, res);
            }
            EngineCommand::SetItemTags { id, tags, reply } => {
                let res = engine.set_item_tags(id, tags);
                send_opt_reply(reply, res);
            }
            EngineCommand::DeleteItem { id, reply } => {
                let res = engine.delete_item(id);
                send_opt_reply(reply, res);
            }
            EngineCommand::DeleteItemsBatch {
                ids,
                undo_budget,
                reply,
            } => {
                let res = engine.delete_items_batch(&ids, undo_budget);
                send_opt_reply(reply, res);
            }
            EngineCommand::RestoreDeletedItem { snapshot, reply } => {
                let res = engine.restore_deleted_item(&snapshot);
                send_opt_reply(reply, res);
            }
            EngineCommand::RestoreDeletedItemsBatch { snapshots, reply } => {
                let res = engine.restore_deleted_items_batch(&snapshots);
                send_opt_reply(reply, res);
            }
            EngineCommand::ClearUnpinned { reply } => {
                let res = engine.clear_unpinned();
                send_opt_reply(reply, res);
            }
            EngineCommand::UpdateConfig(cfg) => {
                if let Err(err) = engine.update_config(*cfg) {
                    tracing::warn!(error = %err, "CoreEngineActor update_config failed");
                }
            }
            EngineCommand::PurgeExpiredOtp { reply } => {
                let res = engine.purge_expired_otp();
                send_opt_reply(reply, res);
            }
            EngineCommand::PruneRetention { reply } => {
                let res = engine.prune_retention();
                send_opt_reply(reply, res);
            }
            EngineCommand::RestoreAllPendingEviction { reply } => {
                let res = engine.restore_all_pending_eviction();
                send_opt_reply(reply, res);
            }
            EngineCommand::PurgePendingEvictionNow { reply } => {
                let res = engine.purge_pending_eviction_now();
                send_opt_reply(reply, res);
            }
            EngineCommand::ShrinkMemory => {
                engine.shrink_memory();
            }
            EngineCommand::ExpandHotIndex(cap) => {
                if let Err(err) = engine.expand_hot_index(cap) {
                    tracing::warn!(error = %err, "CoreEngineActor expand_hot_index failed");
                }
            }
            EngineCommand::SetUiVisible { visible, reply } => {
                let res = engine.set_ui_visible(visible);
                send_opt_reply(reply, res);
            }
            EngineCommand::ReloadFromStorage { reply } => {
                let res = engine.reload_from_storage();
                send_opt_reply(reply, res);
            }
            EngineCommand::ReloadFromStorageIfChanged { reply } => {
                let res = engine.reload_if_externally_modified();
                send_opt_reply(reply, res);
            }
            EngineCommand::ExportVaultDek { reply } => {
                let _ = reply.send(engine.export_vault_dek());
            }
            EngineCommand::RestoreVaultDek { dek, reply } => {
                let _ = reply.send(engine.restore_vault_dek(dek));
            }
            EngineCommand::TryUnlockVaultTrusted { reply } => {
                let _ = reply.send(engine.try_unlock_vault_trusted());
            }
            EngineCommand::InitVaultWithPassphrase {
                passphrase,
                cache_trusted,
                reply,
            } => {
                let _ = reply.send(engine.init_vault_with_passphrase(&passphrase, cache_trusted));
            }
            EngineCommand::UnlockVaultWithPassphrase {
                passphrase,
                cache_trusted,
                reply,
            } => {
                let _ = reply.send(engine.unlock_vault_with_passphrase(&passphrase, cache_trusted));
            }
            EngineCommand::LockVault => {
                if let Err(err) = engine.lock_vault() {
                    tracing::warn!(error = %err, "CoreEngineActor lock_vault failed");
                }
            }
            EngineCommand::ExpireVaultIfTimedOut { reply } => {
                let _ = reply.send(engine.expire_vault_if_timed_out());
            }
            EngineCommand::ResetVault { reply } => {
                let _ = reply.send(engine.reset_vault());
            }
            EngineCommand::ChangeVaultPassphrase {
                current,
                next,
                reply,
            } => {
                let _ = reply.send(engine.change_vault_passphrase(&current, &next));
            }
            EngineCommand::AttachVaultPassphraseWhileUnlocked { next, reply } => {
                let _ = reply.send(engine.attach_vault_passphrase_while_unlocked(&next));
            }
            EngineCommand::EnableVaultTrustedWhileUnlocked { reply } => {
                let _ = reply.send(engine.enable_vault_trusted_while_unlocked());
            }
            EngineCommand::ClearVaultTrustedCache { reply } => {
                let _ = reply.send(engine.clear_vault_trusted_cache());
            }
            EngineCommand::CreateVaultEntry { draft, reply } => {
                let _ = reply.send(engine.create_vault_entry(&draft));
            }
            EngineCommand::UpdateVaultEntry { id, draft, reply } => {
                let _ = reply.send(engine.update_vault_entry(id, &draft));
            }
            EngineCommand::ToggleVaultAutoSubmit { id, reply } => {
                let _ = reply.send(engine.toggle_vault_auto_submit(id));
            }
            EngineCommand::DeleteVaultEntry { id, reply } => {
                let _ = reply.send(engine.delete_vault_entry(id));
            }
            EngineCommand::LoadColdClip { id, reply } => {
                let _ = reply.send(engine.load_cold_clip(id));
            }
            EngineCommand::LoadPastePayload {
                id,
                plain_text_only,
                reply,
            } => {
                let _ = reply.send(engine.load_paste_payload(id, plain_text_only));
            }
            EngineCommand::LoadWriteBatch {
                id,
                force_plain,
                target_os,
                reply,
            } => {
                let _ = reply.send(engine.load_write_batch(id, force_plain, target_os));
            }
            EngineCommand::CaptureUndoSnapshot {
                id,
                max_blob_bytes,
                reply,
            } => {
                let _ = reply.send(engine.capture_undo_snapshot(id, max_blob_bytes));
            }
            EngineCommand::LoadVaultSecret { id, reply } => {
                let _ = reply.send(engine.load_vault_secret(id));
            }
            EngineCommand::LoadVaultSecretPassive { id, reply } => {
                let _ = reply.send(engine.load_vault_secret_passive(id));
            }
            EngineCommand::LoadBlobPng { blob_ref, reply } => {
                let _ = reply.send(engine.service().load_blob_png_bytes(&blob_ref));
            }
            EngineCommand::LoadMergedPlainText {
                ids,
                separator,
                reply,
            } => {
                let _ = reply.send(engine.service().load_merged_plain_text(&ids, &separator));
            }
            EngineCommand::ReclaimDiskSpace { reply } => {
                let _ = reply.send(engine.reclaim_disk_space());
            }
            EngineCommand::CasThumbBytes { reply } => {
                let _ = reply.send(engine.cas_thumb_bytes());
            }
            EngineCommand::CheckpointWalPassive { reply } => {
                engine.checkpoint_wal_passive();
                if let Some(tx) = reply {
                    let _ = tx.send(());
                }
            }
            EngineCommand::CheckpointWalTruncate { reply } => {
                engine.checkpoint_wal_truncate();
                if let Some(tx) = reply {
                    let _ = tx.send(());
                }
            }
            EngineCommand::ExportCbx {
                path,
                passphrase,
                reply,
            } => {
                let pass_ref = passphrase.as_deref().map(Vec::as_slice);
                let _ = reply.send(engine.export_cbx(&path, pass_ref));
            }
            EngineCommand::ImportCbx {
                path,
                passphrase,
                reply,
            } => {
                let pass_ref = passphrase.as_deref().map(Vec::as_slice);
                let _ = reply.send(engine.import_cbx(&path, pass_ref));
            }
            EngineCommand::ImportDitto { path, reply } => {
                let _ = reply.send(engine.import_ditto(&path));
            }
            EngineCommand::TestWebDavConnection {
                endpoint_url,
                username,
                password,
                remote_dir,
                reply,
            } => {
                let _ = reply.send(engine.test_webdav_connection(
                    &endpoint_url,
                    &username,
                    password,
                    &remote_dir,
                ));
            }
            EngineCommand::SyncWebDavNow {
                endpoint_url,
                username,
                password,
                remote_dir,
                e2ee_passphrase,
                reply,
            } => {
                let _ = reply.send(engine.sync_webdav_now(
                    &endpoint_url,
                    &username,
                    password,
                    &remote_dir,
                    &e2ee_passphrase,
                ));
            }
            EngineCommand::IngestLanDropItem { item, reply } => {
                let _ = reply.send(engine.ingest_lan_drop_item(item));
            }
            EngineCommand::Shutdown => break,
        }
    }
    engine.checkpoint_wal_passive();
}
