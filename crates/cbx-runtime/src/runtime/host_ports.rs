//! Adapter exposing [`AppRuntime`] through the typed host ports in [`cbx_ipc::host`], so UI
//! crates call capabilities through narrow traits instead of runtime internals.
use std::path::Path;
use std::sync::Arc;

use super::AppRuntime;
use cbx_domain::{
    BatchDeleteOutcome, BatchRestoreOutcome, CapturedClipboardEvent, CbxExportStats,
    CbxImportStats, ClipItem, ClipItemId, ClipboardPayload, ClipboardXError, DeletedClipSnapshot,
    DiskReclaimOutcome, DittoImportStats, FilterTab, GroupId, InstalledOcrPlugin, PinMoveDirection,
    PortablePreferences, RenderSnapshot, SelfUpdateStrategy, UndoCaptureBudget, UpdateReleaseInfo,
    VaultEntryDraft, VaultEntryId, VaultFailureKind, VaultPassphraseChangePlan, VaultSecretDetail,
    ViewFilterState,
};
use cbx_engine::{CoreEngineActor, SnapshotReadHandle};
use cbx_ipc::host::{
    HistoryService, OcrDownloadStatus, OcrPluginInstaller, OcrPort, UpdatePort, UpdateStatus,
};
use cbx_ocr::OcrPluginManager;

impl AppRuntime {
    /// Update port.
    pub fn updates(&self) -> &dyn UpdatePort {
        self
    }

    /// History service: blocking engine operations plus the render snapshot, safe to move into
    /// background jobs.
    pub fn history(&self) -> Arc<dyn HistoryService> {
        Arc::new(EngineHistory {
            engine: self.engine.clone(),
            snapshot: self.snapshot.clone(),
        })
    }

    /// OCR port.
    pub fn ocr(&self) -> &dyn OcrPort {
        self
    }
}

impl UpdatePort for AppRuntime {
    fn update_status(&self) -> UpdateStatus {
        AppRuntime::update_status(self).to_public()
    }
    fn has_ready_update(&self) -> bool {
        AppRuntime::has_ready_update(self)
    }
    fn is_update_banner_dismissed(&self) -> bool {
        AppRuntime::is_update_banner_dismissed(self)
    }
    fn self_update_strategy(&self) -> SelfUpdateStrategy {
        AppRuntime::self_update_strategy(self)
    }
    fn check_updates_manual(&self) {
        AppRuntime::check_updates_manual(self);
    }
    fn download_update_async(&self, info: UpdateReleaseInfo) {
        AppRuntime::download_update_async(self, info);
    }
    fn apply_staged_update_and_handoff(&self) -> Result<bool, ClipboardXError> {
        AppRuntime::apply_staged_update_and_handoff(self)
    }
    fn ignore_update_version(&self, version: &str) {
        AppRuntime::ignore_update_version(self, version);
    }
    fn open_external_release_page(&self, release_url: &str) -> bool {
        AppRuntime::open_external_release_page(self, release_url)
    }
}

/// Background-safe plugin installer backed by the shared plugin manager.
struct RuntimeOcrInstaller(OcrPluginManager);

impl OcrPluginInstaller for RuntimeOcrInstaller {
    fn install_from_local_zip(
        &self,
        zip_path: &Path,
    ) -> Result<InstalledOcrPlugin, ClipboardXError> {
        self.0
            .install_from_local_zip(zip_path, None)
            .map_err(ClipboardXError::from)
    }
    fn verify_integrity(&self, plugin: &InstalledOcrPlugin) -> Result<String, String> {
        cbx_ocr::verify_installed_plugin_integrity(plugin).map_err(|err| err.to_string())
    }
}

impl OcrPort for AppRuntime {
    fn list_ocr_plugins(&self) -> Vec<InstalledOcrPlugin> {
        AppRuntime::list_ocr_plugins(self)
    }
    fn ocr_plugin_installer(&self) -> Arc<dyn OcrPluginInstaller> {
        Arc::new(RuntimeOcrInstaller(self.ocr_plugins.clone()))
    }
    fn begin_ocr_plugin_change(&self) {
        AppRuntime::begin_ocr_plugin_change(self);
    }
    fn finish_ocr_plugin_install(
        &self,
        install_res: Result<InstalledOcrPlugin, ClipboardXError>,
    ) -> Result<InstalledOcrPlugin, ClipboardXError> {
        AppRuntime::finish_ocr_plugin_install(self, install_res)
    }
    fn uninstall_ocr_plugin(&self, plugin_id: &str) -> Result<(), ClipboardXError> {
        AppRuntime::uninstall_ocr_plugin(self, plugin_id)
    }
    fn ocr_download_status(&self) -> OcrDownloadStatus {
        AppRuntime::ocr_download_status(self)
    }
    fn clear_ocr_download_error(&self) {
        AppRuntime::clear_ocr_download_error(self);
    }
    fn download_rapidocr_async(&self) {
        AppRuntime::download_rapidocr_async(self);
    }
    fn supports_automatic_rapidocr_download(&self) -> bool {
        AppRuntime::supports_automatic_rapidocr_download(self)
    }
    fn native_ocr_available(&self) -> bool {
        AppRuntime::native_ocr_available(self)
    }
    fn native_ocr_short_name(&self) -> &'static str {
        AppRuntime::native_ocr_short_name(self)
    }
    fn active_ocr_short_name(&self) -> String {
        AppRuntime::active_ocr_short_name(self)
    }
    fn has_available_ocr_engine(&self) -> bool {
        AppRuntime::has_available_ocr_engine(self)
    }
    fn is_ocr_running(&self, id: ClipItemId) -> bool {
        AppRuntime::is_ocr_running(self, id)
    }
    fn has_in_flight_ocr(&self) -> bool {
        AppRuntime::has_in_flight_ocr(self)
    }
    fn trigger_ocr_now(&self, id: ClipItemId) {
        AppRuntime::trigger_ocr_now(self, id);
    }
}

/// History service backed by the single-writer engine actor.
struct EngineHistory {
    engine: CoreEngineActor,
    snapshot: SnapshotReadHandle,
}

impl HistoryService for EngineHistory {
    fn render_snapshot(&self) -> Arc<RenderSnapshot> {
        self.snapshot.load_full()
    }
    fn set_filter(&self, filter: ViewFilterState) -> Result<(), ClipboardXError> {
        self.engine.set_filter(filter)
    }
    fn set_ui_visible(&self, visible: bool) {
        self.engine.set_ui_visible(visible);
    }
    fn sync_barrier(&self) -> Result<(), ClipboardXError> {
        self.engine.sync_barrier()
    }
    fn reload_from_storage_if_changed(&self) -> Result<bool, ClipboardXError> {
        self.engine.reload_from_storage_if_changed()
    }
    fn shutdown(&self) {
        self.engine.shutdown();
    }
    fn load_cold_clip(&self, id: ClipItemId) -> Result<ClipItem, ClipboardXError> {
        self.engine.load_cold_clip(id)
    }
    fn load_paste_payload(
        &self,
        id: ClipItemId,
        plain_text_only: bool,
    ) -> Result<ClipboardPayload, ClipboardXError> {
        self.engine.load_paste_payload(id, plain_text_only)
    }
    fn load_blob_png(&self, blob_ref: String) -> Result<Vec<u8>, ClipboardXError> {
        self.engine.load_blob_png(blob_ref)
    }
    fn ingest_event(
        &self,
        event: CapturedClipboardEvent,
    ) -> Result<Option<ClipItemId>, ClipboardXError> {
        self.engine.ingest_event(event)
    }
    fn create_text_item(
        &self,
        text: String,
        alias: String,
        group_id: Option<GroupId>,
    ) -> Result<ClipItemId, ClipboardXError> {
        self.engine.create_text_item(text, alias, group_id)
    }
    fn locate_clip_timeline_index(
        &self,
        id: ClipItemId,
        tab: FilterTab,
    ) -> Result<Option<usize>, ClipboardXError> {
        self.engine.locate_clip_timeline_index(id, tab)
    }
    fn query_unprotected_ids_for_filter(
        &self,
        filter: ViewFilterState,
    ) -> Result<Vec<ClipItemId>, ClipboardXError> {
        self.engine.query_unprotected_ids_for_filter(filter)
    }
    fn capture_undo_snapshot(
        &self,
        id: ClipItemId,
        max_blob_bytes: usize,
    ) -> Result<Option<DeletedClipSnapshot>, ClipboardXError> {
        self.engine.capture_undo_snapshot(id, max_blob_bytes)
    }
    fn delete_item(&self, id: ClipItemId) -> Result<(), ClipboardXError> {
        self.engine.delete_item(id)
    }
    fn delete_items_batch(
        &self,
        ids: Vec<ClipItemId>,
        undo_budget: Option<UndoCaptureBudget>,
    ) -> Result<BatchDeleteOutcome, ClipboardXError> {
        self.engine.delete_items_batch(ids, undo_budget)
    }
    fn restore_deleted_items_batch(
        &self,
        snapshots: Vec<DeletedClipSnapshot>,
    ) -> Result<BatchRestoreOutcome, ClipboardXError> {
        self.engine.restore_deleted_items_batch(snapshots)
    }
    fn pin_item(&self, id: ClipItemId) -> Result<i64, ClipboardXError> {
        self.engine.pin_item(id)
    }
    fn unpin_item(&self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        self.engine.unpin_item(id)
    }
    fn move_pinned_item(
        &self,
        id: ClipItemId,
        direction: PinMoveDirection,
    ) -> Result<Option<i64>, ClipboardXError> {
        self.engine.move_pinned_item(id, direction)
    }
    fn move_pinned_to(
        &self,
        id: ClipItemId,
        target_index: usize,
    ) -> Result<Option<i64>, ClipboardXError> {
        self.engine.move_pinned_to(id, target_index)
    }
    fn toggle_favorite(&self, id: ClipItemId) -> Result<bool, ClipboardXError> {
        self.engine.toggle_favorite(id)
    }
    fn update_alias(&self, id: ClipItemId, alias: String) -> Result<(), ClipboardXError> {
        self.engine.update_alias(id, alias)
    }
    fn set_derived_text(
        &self,
        id: ClipItemId,
        derived_text: Option<String>,
    ) -> Result<(), ClipboardXError> {
        self.engine.set_derived_text(id, derived_text)
    }
    fn add_item_tag(&self, id: ClipItemId, tag: String) -> Result<Vec<String>, ClipboardXError> {
        self.engine.add_item_tag(id, tag)
    }
    fn add_item_tags(
        &self,
        id: ClipItemId,
        tags: Vec<String>,
    ) -> Result<Vec<String>, ClipboardXError> {
        self.engine.add_item_tags(id, tags)
    }
    fn remove_item_tag(&self, id: ClipItemId, tag: String) -> Result<Vec<String>, ClipboardXError> {
        self.engine.remove_item_tag(id, tag)
    }
    fn create_group(&self, name: String) -> Result<GroupId, ClipboardXError> {
        self.engine.create_group(name)
    }
    fn rename_group(&self, id: GroupId, new_name: String) -> Result<String, ClipboardXError> {
        self.engine.rename_group(id, new_name)
    }
    fn delete_group(&self, id: GroupId) -> Result<(), ClipboardXError> {
        self.engine.delete_group(id)
    }
    fn assign_group(
        &self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
    ) -> Result<(), ClipboardXError> {
        self.engine.assign_group(item_id, group_id)
    }
    fn assign_group_batch(
        &self,
        ids: Vec<ClipItemId>,
        group_id: Option<GroupId>,
    ) -> Result<usize, ClipboardXError> {
        self.engine.assign_group_batch(ids, group_id)
    }
    fn load_vault_secret(&self, id: VaultEntryId) -> Result<VaultSecretDetail, ClipboardXError> {
        self.engine.load_vault_secret(id)
    }
    fn load_vault_secret_passive(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, ClipboardXError> {
        self.engine.load_vault_secret_passive(id)
    }
    fn init_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        self.engine
            .init_vault_with_passphrase(passphrase, cache_trusted)
    }
    fn enable_vault_trusted_while_unlocked(&self) -> Result<(), ClipboardXError> {
        self.engine.enable_vault_trusted_while_unlocked()
    }
    fn create_vault_entry(&self, draft: VaultEntryDraft) -> Result<VaultEntryId, ClipboardXError> {
        self.engine.create_vault_entry(draft)
    }
    fn update_vault_entry(
        &self,
        id: VaultEntryId,
        draft: VaultEntryDraft,
    ) -> Result<(), ClipboardXError> {
        self.engine.update_vault_entry(id, draft)
    }
    fn delete_vault_entry(&self, id: VaultEntryId) -> Result<(), ClipboardXError> {
        self.engine.delete_vault_entry(id)
    }
    fn toggle_vault_auto_submit(&self, id: VaultEntryId) -> Result<bool, ClipboardXError> {
        self.engine.toggle_vault_auto_submit(id)
    }
    fn lock_vault(&self) -> Result<(), ClipboardXError> {
        self.engine.lock_vault()
    }
    fn lock_vault_local_only(&self) -> Result<(), ClipboardXError> {
        self.engine.lock_vault_local_only()
    }
    fn apply_vault_passphrase_change(
        &self,
        plan: VaultPassphraseChangePlan,
        current: &[u8],
        next: &[u8],
    ) -> Result<(), VaultFailureKind> {
        super::services::execute_vault_passphrase_change(&self.engine, plan, current, next)
    }
    fn clear_vault_trusted_cache(&self) -> Result<(), ClipboardXError> {
        self.engine.clear_vault_trusted_cache()
    }
    fn export_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<CbxExportStats, ClipboardXError> {
        self.engine.export_cbx(path, passphrase)
    }
    fn import_cbx(
        &self,
        path: &Path,
        passphrase: Option<&[u8]>,
    ) -> Result<(CbxImportStats, Option<PortablePreferences>), ClipboardXError> {
        self.engine.import_cbx(path, passphrase)
    }
    fn import_ditto(&self, path: &Path) -> Result<DittoImportStats, ClipboardXError> {
        self.engine.import_ditto(path)
    }
    fn prune_retention(&self) -> Result<usize, ClipboardXError> {
        self.engine.prune_retention()
    }
    fn reclaim_disk_space(&self) -> Result<DiskReclaimOutcome, ClipboardXError> {
        self.engine.reclaim_disk_space()
    }
    fn clear_unprotected(&self) -> Result<usize, ClipboardXError> {
        self.engine.clear_unprotected()
    }
    fn restore_all_pending_eviction(&self) -> Result<usize, ClipboardXError> {
        self.engine.restore_all_pending_eviction()
    }
    fn purge_pending_eviction_now(&self) -> Result<usize, ClipboardXError> {
        self.engine.purge_pending_eviction_now()
    }
}
