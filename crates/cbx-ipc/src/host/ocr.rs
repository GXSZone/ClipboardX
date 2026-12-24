//! OCR engines, plugin installation and recognition requests.
use std::path::Path;
use std::sync::Arc;

use cbx_domain::{ClipItemId, ClipboardXError, InstalledOcrPlugin};
/// Download and SHA-256 verification state machine for the optional RapidOCR ONNX plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum OcrDownloadStatus {
    #[default]
    Idle,
    Downloading {
        stage: String,
        downloaded_bytes: u64,
        total_bytes: Option<u64>,
    },
    Error(String),
}

/// Blocking plugin file operations, safe to run on a background thread.
pub trait OcrPluginInstaller: Send + Sync {
    /// Installs a plugin from a local `.zip`, validating its manifest and executable.
    fn install_from_local_zip(
        &self,
        zip_path: &Path,
    ) -> Result<InstalledOcrPlugin, ClipboardXError>;
    /// Recomputes the plugin executable digest and checks it against the recorded one;
    /// returns the hex SHA-256 on success.
    fn verify_integrity(&self, plugin: &InstalledOcrPlugin) -> Result<String, String>;
}

/// OCR status, plugin management and recognition.
pub trait OcrPort {
    /// Installed plugins.
    fn list_ocr_plugins(&self) -> Vec<InstalledOcrPlugin>;
    /// Handle for blocking install and verification work.
    fn ocr_plugin_installer(&self) -> Arc<dyn OcrPluginInstaller>;
    /// Marks the start of a plugin install so the active provider is released first.
    fn begin_ocr_plugin_change(&self);
    /// Completes an install started with [`OcrPort::begin_ocr_plugin_change`].
    fn finish_ocr_plugin_install(
        &self,
        install_res: Result<InstalledOcrPlugin, ClipboardXError>,
    ) -> Result<InstalledOcrPlugin, ClipboardXError>;
    /// Removes an installed plugin.
    fn uninstall_ocr_plugin(&self, plugin_id: &str) -> Result<(), ClipboardXError>;
    /// Progress of the official RapidOCR download.
    fn ocr_download_status(&self) -> OcrDownloadStatus;
    /// Clears a failed download state.
    fn clear_ocr_download_error(&self);
    /// Starts downloading the official RapidOCR plugin.
    fn download_rapidocr_async(&self);
    /// Whether this platform can download RapidOCR automatically.
    fn supports_automatic_rapidocr_download(&self) -> bool;
    /// Whether the OS-native OCR engine is usable.
    fn native_ocr_available(&self) -> bool;
    /// Short display name of the OS-native OCR engine.
    fn native_ocr_short_name(&self) -> &'static str;
    /// Short display name of the engine OCR requests currently use.
    fn active_ocr_short_name(&self) -> String;
    /// Whether any OCR engine is usable.
    fn has_available_ocr_engine(&self) -> bool;
    /// Whether recognition is running for `id`.
    fn is_ocr_running(&self, id: ClipItemId) -> bool;
    /// Whether any recognition is running.
    fn has_in_flight_ocr(&self) -> bool;
    /// Starts recognition for the image item `id`; the result arrives as a history update.
    fn trigger_ocr_now(&self, id: ClipItemId);
}
