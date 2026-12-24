//! Typed host contract consumed by the UI: one narrow port trait per capability plus the data
//! types that cross the boundary. Calls are in-process; nothing here is serialized.
//!
//! - Reads return the latest published state without waiting on the host.
//! - Commands report their outcome through the return value or a later event.
pub mod history;
pub mod ocr;
pub mod update;
pub use history::HistoryService;
pub use ocr::{OcrDownloadStatus, OcrPluginInstaller, OcrPort};
pub use update::{UpdatePort, UpdateStatus};
