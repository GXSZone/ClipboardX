#![forbid(unsafe_code)]
//! Typed client handle the UI uses to reach the host.
//!
//! Views hold a [`Host`] instead of runtime or engine objects; every capability is reached
//! through a narrow port from [`cbx_ipc::host`]. The handle is cheap to clone and lives on the
//! UI thread; [`Host::history`] and [`Host::desktop`] return `Send` handles for background jobs.
use std::rc::Rc;
use std::sync::Arc;

use cbx_ipc::host::{
    CapturePort, ConfigPort, DataPort, DesktopPort, HistoryService, HostPorts, HotkeyPort, OcrPort,
    PastePort, ShellPort, SyncPort, UpdatePort, VaultSessionPort,
};

/// UI-thread handle to the host.
#[derive(Clone)]
pub struct Host {
    ports: Rc<dyn HostPorts>,
}

impl Host {
    /// Wraps a host implementation.
    pub fn new(ports: Rc<dyn HostPorts>) -> Self {
        Self { ports }
    }

    /// Update checks and installation.
    pub fn updates(&self) -> &dyn UpdatePort {
        self.ports.updates()
    }
    /// OCR engines and plugins.
    pub fn ocr(&self) -> &dyn OcrPort {
        self.ports.ocr()
    }
    /// Configuration.
    pub fn config(&self) -> &dyn ConfigPort {
        self.ports.config()
    }
    /// Capture pause and foreground target.
    pub fn capture(&self) -> &dyn CapturePort {
        self.ports.capture()
    }
    /// Paste, copy and the paste queue.
    pub fn paste(&self) -> &dyn PastePort {
        self.ports.paste()
    }
    /// WebDAV sync and LAN quick-drop.
    pub fn sync(&self) -> &dyn SyncPort {
        self.ports.sync()
    }
    /// Global shortcuts.
    pub fn hotkeys(&self) -> &dyn HotkeyPort {
        self.ports.hotkeys()
    }
    /// Data directory, storage usage and diagnostics.
    pub fn data(&self) -> &dyn DataPort {
        self.ports.data()
    }
    /// Vault unlock session.
    pub fn vault(&self) -> &dyn VaultSessionPort {
        self.ports.vault()
    }
    /// UI events, toasts, modal state and lifecycle.
    pub fn shell(&self) -> &dyn ShellPort {
        self.ports.shell()
    }
    /// Background-safe history service.
    pub fn history(&self) -> Arc<dyn HistoryService> {
        self.ports.history()
    }
    /// Background-safe desktop integration.
    pub fn desktop(&self) -> Arc<dyn DesktopPort> {
        self.ports.desktop()
    }
}
