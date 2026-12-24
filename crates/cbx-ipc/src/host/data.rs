//! Storage usage, data location, diagnostics and imported preferences.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cbx_config::{AppPaths, DataDirSource, PlannedStorageSwitch};
use cbx_domain::{ClipboardXError, OsKind, PortablePreferences};

/// Breakdown of local encrypted storage disk usage in bytes.
#[derive(Debug, Clone, Copy, Default)]
pub struct StorageBreakdown {
    pub db_bytes: u64,
    pub blobs_bytes: u64,
    pub thumbs_bytes: u64,
}
impl StorageBreakdown {
    pub fn total_bytes(self) -> u64 {
        self.db_bytes
            .saturating_add(self.blobs_bytes)
            .saturating_add(self.thumbs_bytes)
    }
}

/// Data directory, storage usage and maintenance entry points.
pub trait DataPort {
    /// Bytes used by the database, blobs and thumbnails.
    fn storage_breakdown(&self) -> StorageBreakdown;
    /// Active data directory.
    fn data_dir(&self) -> &Path;
    /// Directory holding downloaded update packages.
    fn updates_dir(&self) -> &Path;
    /// Default directory offered for `.cbx` backups.
    fn backup_dir(&self) -> PathBuf;
    /// Why the active data directory was chosen.
    fn data_dir_source(&self) -> DataDirSource;
    /// Resolved application paths.
    fn app_paths_snapshot(&self) -> AppPaths;
    /// Stages a data-directory switch and relaunches into it.
    fn stage_storage_switch_and_relaunch(
        &self,
        plan: &PlannedStorageSwitch,
    ) -> Result<(), ClipboardXError>;
    /// Applies preferences restored from a `.cbx` archive made on `source_os`.
    fn apply_imported_cbx_preferences(
        &self,
        source_os: Option<OsKind>,
        restored_cfg_opt: Option<PortablePreferences>,
    );
    /// Opens the log directory in the file manager.
    fn open_logs_directory(&self) -> Result<(), ClipboardXError>;
    /// Copies a redacted diagnostic report to the clipboard.
    fn copy_diagnostic_report_to_clipboard(&self) -> Result<(), ClipboardXError>;
    /// Releases caches the hidden panel does not need.
    fn reclaim_storage_memory(&self);
    /// Default Ditto database location on this machine, if present.
    fn default_ditto_db_path(&self) -> Option<PathBuf>;
    /// Background-safe job that deletes paste staging, editor scratch, stale update packages
    /// and inactive logs over budget; returns the bytes freed.
    fn transient_cache_pruner(&self) -> Arc<dyn Fn() -> u64 + Send + Sync>;
}
