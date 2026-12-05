use std::num::NonZeroUsize;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{CapturedClipboardEvent, ClipItemId, OcrError, SelfUpdateStrategy};

/// Minimal opaque native OS window handle passed across platform micro-crates without
/// introducing any lateral dependency between OS implementation crates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NativeWindowHandle(pub NonZeroUsize);

impl NativeWindowHandle {
    /// Creates a handle from a raw pointer-sized integer, returning `None` for zero.
    pub const fn new(raw: usize) -> Option<Self> {
        match NonZeroUsize::new(raw) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    /// Returns the raw pointer-sized handle value for consumption inside the owning OS micro-crate.
    pub const fn raw(self) -> usize {
        self.0.get()
    }
}

/// Opaque handle representing a previously focused external OS window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ForegroundWindowToken(pub isize);

/// Logical screen rectangle in DIP coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl LogicalRect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Physical screen rectangle in integer device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PhysicalRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Physical screen point in integer device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PhysicalPoint {
    pub x: i32,
    pub y: i32,
}

/// Logical window surface identity used by `GpuImageRegistry` and window coordinators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceId {
    Main,
    HoverPreview,
    TrayMenu,
    Sticker(u64),
}

/// Global hotkey events emitted by OS listeners.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyEventKind {
    TogglePanelPressed,
    TogglePanelReleased,
    ToggleCompactPressed,
    TogglePausePressed,
}

/// Control keys used by the account autofill sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SimulatedKey {
    Tab,
    Enter,
}

/// Semantic actions emitted from system tray menus across Windows, macOS, and Linux.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayMenuAction {
    TogglePanel,
    TogglePauseMonitoring,
    ClearHistoryKeepFavoritesAndAccounts,
    OpenSettings,
    Quit,
}

/// Event emitted by the system tray backend (`PL-07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    PrimaryClick,
    OpenCustomMenu { x: i32, y: i32 },
    Action(TrayMenuAction),
}

/// Cross-process single-instance wakeup payload (`PL-07`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WakeupCommand {
    ShowPanel,
    TogglePanel,
}

/// OS power-state transition notifications (`PL-08`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PowerEvent {
    SystemResumed,
    SessionUnlocked,
}

/// Unified OS-event-driven stream fed to the shell and engine (zero polling, `ADR-05`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopEvent {
    ClipboardChanged(CapturedClipboardEvent),
    Hotkey(HotkeyEventKind),
    Tray(TrayEvent),
    Wakeup(WakeupCommand),
    Power(PowerEvent),
    ForegroundAppChanged {
        app_name: Option<String>,
        is_fullscreen: bool,
    },
    OutsideClick,
}

/// Native OS OCR availability probed once in background (`PL-08`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeOcrAvailability {
    Available { short_name: Arc<str> },
    Unsupported { reason: Arc<str> },
}

/// Immutable OCR capability snapshot published via `ArcSwap` for 0ns UI reads (`OC-01`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrCapabilitySnapshot {
    pub active_engine_id: Arc<str>,
    pub active_display_name: Arc<str>,
    pub is_ready: bool,
    pub native_status: NativeOcrAvailability,
    pub installed_plugin_ids: Arc<[Arc<str>]>,
}

impl Default for OcrCapabilitySnapshot {
    fn default() -> Self {
        Self {
            active_engine_id: Arc::from("probing"),
            active_display_name: Arc::from("Probing..."),
            is_ready: false,
            native_status: NativeOcrAvailability::Unsupported {
                reason: Arc::from("probing"),
            },
            installed_plugin_ids: Arc::from([]),
        }
    }
}

/// Recognized text payload returned by an OCR backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OcrOutput {
    pub full_text: String,
    pub provider_id: String,
}

/// Pure domain event emitted by `cbx-ocr` when a recognition job finishes,
/// decoupling `OC-01` from `EN-02` without circular crate dependencies.
#[derive(Debug)]
pub struct OcrResultEvent {
    pub request_id: u64,
    pub item_id: ClipItemId,
    pub result: Result<OcrOutput, OcrError>,
}

/// Metadata for an available signed release update (`UP-01`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReleaseInfo {
    pub version: String,
    pub published_at: String,
    pub release_url: String,
    pub notes: String,
    pub download_url: String,
    pub sha256_hex: String,
    pub signature_hex: String,
}

impl UpdateReleaseInfo {
    /// Returns the short `YYYY-MM-DD` date slice when `published_at` is an ISO-8601 timestamp.
    pub fn published_date(&self) -> &str {
        let trimmed = self.published_at.trim();
        if let Some((date_part, _)) = trimmed.split_once('T') {
            date_part
        } else {
            trimmed
        }
    }

    /// Parses human-readable changelog bullet points from `notes`.
    pub fn note_items(&self) -> Vec<String> {
        let mut items = Vec::new();
        for raw in self.notes.lines() {
            let line = raw.trim();
            if line.is_empty()
                || line.starts_with('#')
                || line.starts_with("**Full Changelog**")
                || line.starts_with("Full Changelog:")
            {
                continue;
            }
            let stripped = line
                .strip_prefix("• ")
                .or_else(|| line.strip_prefix("- "))
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| line.strip_prefix('•'))
                .unwrap_or(line)
                .replace("**", "");
            let cleaned = stripped.trim();
            if !cleaned.is_empty() {
                items.push(cleaned.to_owned());
            }
        }
        items
    }

    /// Returns the first meaningful changelog line for compact banner summaries.
    pub fn headline_note(&self) -> Option<String> {
        self.note_items().into_iter().next()
    }
}

/// Outcome returned by `PL-08::apply_verified_update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateApplyResult {
    /// Replacement succeeded or helper launched; the current process should exit cleanly.
    RestartRequired { strategy: SelfUpdateStrategy },
    /// Self-update is unsupported in this installation; open `release_url` externally.
    ManualOpenRequired { release_url: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_window_handle_rejects_zero_and_preserves_nonzero() {
        assert!(NativeWindowHandle::new(0).is_none());
        let handle = NativeWindowHandle::new(0x1234_5678);
        assert!(handle.is_some());
        if let Some(h) = handle {
            assert_eq!(h.raw(), 0x1234_5678);
        }
    }

    #[test]
    fn update_release_info_parses_date_and_bullets() {
        let info = UpdateReleaseInfo {
            version: "0.9.0".to_owned(),
            published_at: "2026-12-05T10:00:00Z".to_owned(),
            release_url: "https://github.com/GXSZone/ClipboardX/releases/tag/v0.9.0".to_owned(),
            notes: "### Highlights\n- **Fast search**: <0.1ms\n• Clean history\nFull Changelog: x"
                .to_owned(),
            download_url: "https://example.com/app.zip".to_owned(),
            sha256_hex: "aa".repeat(32),
            signature_hex: "bb".repeat(64),
        };
        assert_eq!(info.published_date(), "2026-12-05");
        assert_eq!(
            info.note_items(),
            vec!["Fast search: <0.1ms".to_owned(), "Clean history".to_owned()]
        );
        assert_eq!(info.headline_note().as_deref(), Some("Fast search: <0.1ms"));
    }
}
