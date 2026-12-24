//! Adapter exposing [`AppRuntime`] through the typed host ports in [`cbx_ipc::host`], so UI
//! crates call capabilities through narrow traits instead of runtime internals.
use std::path::Path;
use std::sync::Arc;

use cbx_domain::{
    ClipItemId, ClipboardXError, InstalledOcrPlugin, SelfUpdateStrategy, UpdateReleaseInfo,
};
use cbx_ipc::host::{OcrDownloadStatus, OcrPluginInstaller, OcrPort, UpdatePort, UpdateStatus};
use cbx_ocr::OcrPluginManager;

use super::AppRuntime;

impl AppRuntime {
    /// Update port.
    pub fn updates(&self) -> &dyn UpdatePort {
        self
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
