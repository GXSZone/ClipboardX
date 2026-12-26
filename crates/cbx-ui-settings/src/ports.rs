//! Narrow capability port bundle consumed by [`crate::SettingsView`].
//!
//! Excludes full [`cbx_client::Host`], plain history queries/commands, vault secret decryption,
//! and clipboard capture/autofill privileges.

use std::rc::Rc;
use std::sync::Arc;

use cbx_client::{LifecycleCapability, SettingsCapability};
use cbx_ipc::host::{
    ConfigPort, DataPort, DesktopPort, HistoryMaintenancePort, HotkeyPort, OcrPort,
    PreviewCopyPort, ShellPort, SyncPort, UpdatePort, VaultSessionPort,
};

/// Least-privilege capability bundle injected into [`crate::SettingsView`].
#[derive(Clone)]
pub struct SettingsViewPorts {
    pub settings: SettingsCapability,
    pub lifecycle: LifecycleCapability,
    pub desktop: Arc<dyn DesktopPort>,
    pub copy: Rc<dyn PreviewCopyPort>,
    pub reconcile_paste_queue: Rc<dyn Fn()>,
}

impl SettingsViewPorts {
    pub fn config(&self) -> &dyn ConfigPort {
        self.settings.config()
    }

    pub fn hotkeys(&self) -> &dyn HotkeyPort {
        self.settings.hotkeys()
    }

    pub fn sync(&self) -> &dyn SyncPort {
        self.settings.sync()
    }

    pub fn ocr(&self) -> &dyn OcrPort {
        self.settings.ocr()
    }

    pub fn updates(&self) -> &dyn UpdatePort {
        self.settings.updates()
    }

    pub fn data(&self) -> &dyn DataPort {
        self.settings.data()
    }

    pub fn vault(&self) -> &dyn VaultSessionPort {
        self.settings.vault_session()
    }

    pub fn maintenance(&self) -> Arc<dyn HistoryMaintenancePort> {
        self.settings.maintenance()
    }

    pub fn shell(&self) -> &dyn ShellPort {
        self.lifecycle.shell()
    }

    pub fn desktop(&self) -> Arc<dyn DesktopPort> {
        Arc::clone(&self.desktop)
    }

    pub fn copy(&self) -> &dyn PreviewCopyPort {
        &*self.copy
    }

    pub fn reconcile_paste_queue(&self) {
        (self.reconcile_paste_queue)();
    }
}

#[cfg(test)]
pub(crate) fn test_ports_from_host(host: &cbx_client::Host) -> SettingsViewPorts {
    let paste = host.paste_port();
    SettingsViewPorts {
        settings: host.settings_capability(),
        lifecycle: host.lifecycle_capability(),
        desktop: host.desktop(),
        copy: Rc::clone(&paste) as Rc<dyn PreviewCopyPort>,
        reconcile_paste_queue: Rc::new(move || paste.reconcile_paste_queue()),
    }
}
