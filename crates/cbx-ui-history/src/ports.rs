//! Narrow capability port bundle consumed by [`crate::HistoryPanel`].
//!
//! Excludes full [`cbx_client::Host`], engine shutdown (`EngineLifecyclePort`), global shortcut
//! management (`HotkeyPort`), full storage data/migration (`DataPort`), and archive/retention
//! maintenance (`HistoryMaintenancePort`).

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use cbx_client::{CommandCapability, QueryCapability, VaultCapability};
use cbx_domain::{ClipboardXError, DiskReclaimOutcome, ProjectionRevision};
use cbx_ipc::host::{
    CapturePort, ConfigPort, DesktopPort, HistoryCommandPort, HistoryQueryPort, OcrPort, PastePort,
    ShellPort, SyncPort, UpdatePort, VaultDataPort, VaultSessionPort,
};

/// Projection rebuild callback used when a checked write commits with a pending projection refresh.
pub type ProjectionRebuilder =
    Arc<dyn Fn() -> Result<ProjectionRevision, ClipboardXError> + Send + Sync>;

/// Disk reclaim callback invoked after bulk delete clears history without undo snapshots.
pub type DiskReclaimer = Arc<dyn Fn() -> Result<DiskReclaimOutcome, ClipboardXError> + Send + Sync>;

/// Clear-unprotected callback invoked from the panel confirmation dialog.
pub type UnprotectedClearer = Arc<dyn Fn() -> Result<usize, ClipboardXError> + Send + Sync>;

/// Least-privilege capability bundle injected into [`crate::HistoryPanel`].
#[derive(Clone)]
pub struct HistoryPanelPorts {
    pub query: QueryCapability,
    pub commands: CommandCapability,
    pub vault: VaultCapability,
    pub capture: Rc<dyn CapturePort>,
    pub config: Rc<dyn ConfigPort>,
    pub sync: Rc<dyn SyncPort>,
    pub ocr: Rc<dyn OcrPort>,
    pub updates: Rc<dyn UpdatePort>,
    pub shell: Rc<dyn ShellPort>,
    pub desktop: Arc<dyn DesktopPort>,
    pub backup_dir: Rc<dyn Fn() -> PathBuf>,
    pub rebuild_projections: ProjectionRebuilder,
    pub reclaim_disk_space: DiskReclaimer,
    pub clear_unprotected: UnprotectedClearer,
}

impl HistoryPanelPorts {
    pub fn query(&self) -> Arc<dyn HistoryQueryPort> {
        self.query.history()
    }

    pub fn commands(&self) -> Arc<dyn HistoryCommandPort> {
        self.commands.history()
    }

    pub fn vault_data(&self) -> Arc<dyn VaultDataPort> {
        self.vault.data()
    }

    pub fn vault(&self) -> &dyn VaultSessionPort {
        self.vault.session()
    }

    pub fn paste(&self) -> &dyn PastePort {
        self.commands.paste()
    }

    pub fn capture(&self) -> &dyn CapturePort {
        &*self.capture
    }

    pub fn config(&self) -> &dyn ConfigPort {
        &*self.config
    }

    pub fn sync(&self) -> &dyn SyncPort {
        &*self.sync
    }

    pub fn ocr(&self) -> &dyn OcrPort {
        &*self.ocr
    }

    pub fn updates(&self) -> &dyn UpdatePort {
        &*self.updates
    }

    pub fn shell(&self) -> &dyn ShellPort {
        &*self.shell
    }

    pub fn desktop(&self) -> Arc<dyn DesktopPort> {
        Arc::clone(&self.desktop)
    }

    pub fn backup_dir(&self) -> PathBuf {
        (self.backup_dir)()
    }

    pub fn rebuild_projections_fn(&self) -> ProjectionRebuilder {
        Arc::clone(&self.rebuild_projections)
    }

    pub fn reclaim_disk_space_fn(&self) -> DiskReclaimer {
        Arc::clone(&self.reclaim_disk_space)
    }

    pub fn clear_unprotected_fn(&self) -> UnprotectedClearer {
        Arc::clone(&self.clear_unprotected)
    }
}

#[cfg(test)]
pub(crate) fn test_ports_from_host(host: &cbx_client::Host) -> HistoryPanelPorts {
    let data = host.data_port();
    let maint_rebuild = host.settings_capability().maintenance();
    let maint_reclaim = Arc::clone(&maint_rebuild);
    let maint_clear = Arc::clone(&maint_rebuild);
    HistoryPanelPorts {
        query: host.query_capability(),
        commands: host.command_capability(),
        vault: host.vault_capability(),
        capture: host.capture_port(),
        config: host.config_port(),
        sync: host.sync_port(),
        ocr: host.ocr_port(),
        updates: host.update_port(),
        shell: host.shell_port(),
        desktop: host.desktop(),
        backup_dir: Rc::new(move || data.backup_dir()),
        rebuild_projections: Arc::new(move || maint_rebuild.rebuild_projections()),
        reclaim_disk_space: Arc::new(move || maint_reclaim.reclaim_disk_space()),
        clear_unprotected: Arc::new(move || maint_clear.clear_unprotected()),
    }
}
