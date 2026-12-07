//! Shared data types exchanged across ClipboardX OS backends and the platform facade.

use std::path::PathBuf;

/// Global physical screen point `(x, y)` in top-left origin coordinates.
pub type ScreenPoint = (i32, i32);

/// Global physical screen rectangle `(left, top, right, bottom)` as a half-open box `[l, r) × [t, b)`.
pub type ScreenRect = (i32, i32, i32, i32);

/// Metadata describing the currently focused foreground desktop application.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveWindowInfo {
    /// Human-readable application display name or executable stem (e.g. `"Code"`, `"Safari"`).
    pub app_name: Option<String>,
    /// Platform-specific application identifier (e.g. Windows exe path, macOS bundle ID, X11 WM_CLASS).
    pub app_id: Option<String>,
    /// Current foreground window title when available (never logged at info/warn level).
    pub window_title: Option<String>,
}

/// Eight-directional resize handle edge for borderless floating windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowResizeEdge {
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    TopLeft,
}

/// Geometry parameters for positioning and hit-testing the non-activating hover preview popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverPopupPlacement {
    pub phys_canvas_w: i32,
    pub phys_canvas_h: i32,
    pub phys_card_w: i32,
    pub phys_card_h: i32,
    pub phys_card_radius: i32,
    pub phys_shadow_margin: i32,
    pub phys_row_center_y: i32,
    pub gap_phys: i32,
}

/// Payload transferred from ClipboardX to an external desktop application via native drag-and-drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDragData {
    /// Plain UTF-8 text exposed as native text / URL formats.
    Text(String),
    /// Local file paths exposed as native file-drop formats (`CF_HDROP`, file URLs, `text/uri-list`).
    Files(Vec<PathBuf>),
}

/// Consistent text/rich-text snapshot captured inside a single OS clipboard lock.
///
/// On Windows, reading `CF_UNICODETEXT`, `HTML Format`, `Rich Text Format`, and `CF_LOCALE`
/// within one `OpenClipboard`/`CloseClipboard` transaction prevents cross-format tearing when
/// Chromium/Electron/WebView apps lazily materialize clipboard formats, and retains raw
/// UTF-16LE bytes alongside `CF_LOCALE` for deterministic corruption detection and recovery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AtomicClipboardTextSnapshot {
    /// OS clipboard sequence counter observed inside the lock, when supported.
    pub sequence: Option<u64>,
    /// Raw `CF_UNICODETEXT` bytes up to (excluding) the first NUL UTF-16 code unit.
    pub plain_utf16_le_bytes: Option<Vec<u8>>,
    /// Decoded UTF-8 plain text truncated cleanly at the first NUL terminator.
    pub plain_text: Option<String>,
    /// Decoded UTF-8 HTML payload (`HTML Format`), when available.
    pub html_raw: Option<String>,
    /// Decoded RTF payload (`Rich Text Format`), when available.
    pub rtf_raw: Option<String>,
    /// 32-bit Windows `CF_LOCALE` LCID (e.g. `0x0804` for `zh-CN`), when advertised.
    pub locale_lcid: Option<u32>,
}

/// Outcome of an atomic single-lock clipboard text snapshot attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AtomicTextSnapshotResult {
    /// Platform does not use the atomic single-lock text snapshot path; use standard reader.
    Unsupported,
    /// Platform supports atomic snapshots, but the clipboard lock was contended or the sequence
    /// counter changed mid-read; caller must retry rather than falling back to multi-lock reads.
    RetryableFailure,
    /// Consistent snapshot captured within a single OS clipboard lock.
    Snapshot(AtomicClipboardTextSnapshot),
}

/// Terminal outcome of a native OS drag-and-drop operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeDragOutcome {
    /// Target application accepted the dropped payload.
    Dropped,
    /// User cancelled the drag (e.g. pressed `Esc` or released over a non-drop surface).
    Cancelled,
    /// Native drag-out is unsupported or unavailable in the current OS / session state.
    Unsupported,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_support_default_clone_and_equality() {
        let info = ActiveWindowInfo::default();
        assert_eq!(info.app_name, None);
        assert_eq!(info.app_id, None);
        assert_eq!(info.window_title, None);

        let placement = HoverPopupPlacement {
            phys_canvas_w: 360,
            phys_canvas_h: 420,
            phys_card_w: 320,
            phys_card_h: 260,
            phys_card_radius: 10,
            phys_shadow_margin: 16,
            phys_row_center_y: 200,
            gap_phys: 8,
        };
        assert_eq!(placement, placement);
        assert_ne!(WindowResizeEdge::TopLeft, WindowResizeEdge::BottomRight);

        let drag_text = NativeDragData::Text("hello".to_owned());
        let drag_files = NativeDragData::Files(vec![PathBuf::from("a.png")]);
        assert_ne!(drag_text, drag_files);
        assert_eq!(NativeDragOutcome::Dropped, NativeDragOutcome::Dropped);
        assert_ne!(NativeDragOutcome::Cancelled, NativeDragOutcome::Unsupported);
    }
}
