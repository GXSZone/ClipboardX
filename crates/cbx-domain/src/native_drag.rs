//! Payload, badge and outcome of dragging a clip out of the panel into another application.
use std::path::PathBuf;

/// Payload transferred from ClipboardX to an external desktop application via native drag-and-drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDragData {
    Text(String),
    Files(Vec<PathBuf>),
}
/// Terminal outcome of a native OS drag-and-drop operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeDragOutcome {
    Dropped,
    Cancelled,
    Unsupported,
}
/// Visual specification for the floating `28×28` rounded type badge that follows the cursor
/// during cross-window native drag-out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDragBadgeVisual {
    pub label: String,
    pub bg_rgb: u32,
    pub fg_rgb: u32,
}
impl NativeDragBadgeVisual {
    pub fn new(label: impl Into<String>, bg_rgb: u32, fg_rgb: u32) -> Self {
        Self {
            label: label.into(),
            bg_rgb,
            fg_rgb,
        }
    }
}
