#![forbid(unsafe_code)]
//! Typed client handle and consumer-scoped narrow capability handles the UI uses to reach the host.
//!
//! Full composition roots hold [`Host`], while individual views and sub-windows receive only the
//! narrow capability handle matching their least-privilege consumer role ([`QueryCapability`],
//! [`CommandCapability`], [`PreviewCapability`], [`VaultCapability`], [`SettingsCapability`],
//! or [`LifecycleCapability`]). Narrow handles never provide an upward escape back to [`Host`].
//!
//! # Compile-Time Least-Privilege Invariants
//!
//! Positive example — a preview consumer holding only [`PreviewCapability`] reads configuration,
//! persists hover zoom steps, and surfaces preview toasts:
//!
//! ```no_run
//! use cbx_client::PreviewCapability;
//!
//! fn drive_preview(preview: &PreviewCapability) {
//!     let _cfg = preview.config().snapshot_config();
//!     preview.config().persist_hover_zoom_steps(true, 2);
//!     let _paste = preview.paste();
//!     preview.push_toast("copied".to_owned());
//! }
//! ```
//!
//! Negative example 1 — a preview consumer cannot shut down the engine or request app quit:
//!
//! ```compile_fail,E0599
//! use cbx_client::PreviewCapability;
//!
//! fn try_shutdown_from_preview(preview: &PreviewCapability) {
//!     preview.shell().request_quit();
//! }
//! ```
//!
//! Negative example 2 — a preview consumer cannot access vault sessions or secrets:
//!
//! ```compile_fail,E0599
//! use cbx_client::PreviewCapability;
//!
//! fn try_read_vault_from_preview(preview: &PreviewCapability) {
//!     let _ = preview.vault();
//! }
//! ```
//!
//! Negative example 3 — a preview consumer cannot escalate back to a full [`Host`]:
//!
//! ```compile_fail,E0599
//! use cbx_client::{Host, PreviewCapability};
//!
//! fn try_escalate_to_full_host(preview: &PreviewCapability) -> Host {
//!     preview.into_host()
//! }
//! ```

use std::rc::Rc;
use std::sync::Arc;

use cbx_ipc::host::{
    CapturePort, ConfigPort, DataPort, DesktopPort, HistoryService, HostPorts, HotkeyPort, OcrPort,
    PastePort, ShellPort, SyncPort, UpdatePort, VaultSessionPort,
};

/// UI-thread full handle to the host, retained only by the top-level shell composition root.
#[derive(Clone)]
pub struct Host {
    ports: Rc<dyn HostPorts>,
}

impl Host {
    /// Wraps a host implementation.
    pub fn new(ports: Rc<dyn HostPorts>) -> Self {
        Self { ports }
    }

    /// Projects a read-oriented history query capability without vault session or quit access.
    pub fn query_capability(&self) -> QueryCapability {
        QueryCapability {
            history: self.ports.history(),
        }
    }

    /// Projects a write-command and paste capability without vault session unlock or quit access.
    pub fn command_capability(&self) -> CommandCapability {
        CommandCapability {
            ports: Rc::clone(&self.ports),
        }
    }

    /// Projects a preview-only capability restricted to config theme/zoom, clipboard copy, and toast.
    pub fn preview_capability(&self) -> PreviewCapability {
        PreviewCapability {
            ports: Rc::clone(&self.ports),
        }
    }

    /// Projects a vault capability scoped to unlock sessions and vault entry commands.
    pub fn vault_capability(&self) -> VaultCapability {
        VaultCapability {
            ports: Rc::clone(&self.ports),
        }
    }

    /// Projects a settings capability scoped to preferences, hotkeys, sync, OCR, updates, and data.
    pub fn settings_capability(&self) -> SettingsCapability {
        SettingsCapability {
            ports: Rc::clone(&self.ports),
        }
    }

    /// Projects a lifecycle capability scoped to shell events and application shutdown/relaunch.
    pub fn lifecycle_capability(&self) -> LifecycleCapability {
        LifecycleCapability {
            ports: Rc::clone(&self.ports),
        }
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

/// History query capability scoped to background-safe snapshot and query reads without vault
/// unlock or shell lifecycle authority.
#[derive(Clone)]
pub struct QueryCapability {
    history: Arc<dyn HistoryService>,
}

impl QueryCapability {
    pub fn history(&self) -> Arc<dyn HistoryService> {
        Arc::clone(&self.history)
    }
}

/// Checked history write and paste capability without vault session unlock or shutdown authority.
#[derive(Clone)]
pub struct CommandCapability {
    ports: Rc<dyn HostPorts>,
}

impl CommandCapability {
    pub fn paste(&self) -> &dyn PastePort {
        self.ports.paste()
    }

    pub fn history(&self) -> Arc<dyn HistoryService> {
        self.ports.history()
    }
}

/// Least-privilege capability for preview surfaces: read config snapshots, persist hover zoom,
/// write copy snippets to the clipboard, and surface preview feedback toasts.
#[derive(Clone)]
pub struct PreviewCapability {
    ports: Rc<dyn HostPorts>,
}

impl PreviewCapability {
    pub fn config(&self) -> &dyn ConfigPort {
        self.ports.config()
    }

    pub fn paste(&self) -> &dyn PastePort {
        self.ports.paste()
    }

    pub fn push_toast(&self, message: String) {
        self.ports.shell().push_toast(message);
    }
}

/// Vault-scoped capability for unlock/lock sessions and checked credential mutations.
#[derive(Clone)]
pub struct VaultCapability {
    ports: Rc<dyn HostPorts>,
}

impl VaultCapability {
    pub fn session(&self) -> &dyn VaultSessionPort {
        self.ports.vault()
    }

    pub fn history(&self) -> Arc<dyn HistoryService> {
        self.ports.history()
    }
}

/// Settings-scoped capability exposing configuration, hotkeys, sync, OCR, updates, and storage data.
#[derive(Clone)]
pub struct SettingsCapability {
    ports: Rc<dyn HostPorts>,
}

impl SettingsCapability {
    pub fn config(&self) -> &dyn ConfigPort {
        self.ports.config()
    }

    pub fn hotkeys(&self) -> &dyn HotkeyPort {
        self.ports.hotkeys()
    }

    pub fn sync(&self) -> &dyn SyncPort {
        self.ports.sync()
    }

    pub fn ocr(&self) -> &dyn OcrPort {
        self.ports.ocr()
    }

    pub fn updates(&self) -> &dyn UpdatePort {
        self.ports.updates()
    }

    pub fn data(&self) -> &dyn DataPort {
        self.ports.data()
    }
}

/// Lifecycle-scoped capability exposing shell events and application shutdown/relaunch controls.
#[derive(Clone)]
pub struct LifecycleCapability {
    ports: Rc<dyn HostPorts>,
}

impl LifecycleCapability {
    pub fn shell(&self) -> &dyn ShellPort {
        self.ports.shell()
    }
}
