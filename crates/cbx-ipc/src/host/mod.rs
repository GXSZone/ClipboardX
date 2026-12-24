//! Typed host contract consumed by the UI: one narrow port trait per capability plus the data
//! types that cross the boundary. Calls are in-process; nothing here is serialized.
//!
//! - Reads return the latest published state without waiting on the host.
//! - Commands report their outcome through the return value or a later event.
pub mod capture;
pub mod config;
pub mod data;
pub mod desktop;
pub mod events;
pub mod history;
pub mod hotkey;
pub mod modal;
pub mod ocr;
pub mod paste;
pub mod shell;
pub mod sync;
pub mod update;
pub mod vault;
pub use capture::CapturePort;
pub use config::ConfigPort;
pub use data::{DataPort, StorageBreakdown};
pub use desktop::DesktopPort;
pub use events::UiEvent;
pub use history::HistoryService;
pub use hotkey::{HotkeyPort, HotkeySlot};
pub use modal::ModalDialogGuard;
pub use ocr::{OcrDownloadStatus, OcrPluginInstaller, OcrPort};
pub use paste::PastePort;
pub use shell::ShellPort;
pub use sync::{
    LanDropSession, LoadedSyncCredentials, SyncPort, SyncRunFailure, SyncService,
    WebDavSyncRequest, WebDavSyncUiSnapshot,
};
pub use update::{UpdatePort, UpdateStatus};
pub use vault::VaultSessionPort;
