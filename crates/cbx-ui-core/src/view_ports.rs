//! Narrow consumer-scoped capability ports that UI views depend on instead of any concrete host
//! or runtime object.
//!
//! Each port exposes only the methods required by one UI surface so views stay testable with
//! minimal in-memory fakes and cannot escalate to unrelated privileges (such as engine shutdown,
//! vault decryption, or full host handles). Concrete runtime adapters live in the shell
//! composition layer (`cbx-ui-shell`).
//!
//! # Compile-Time Least-Privilege Invariants
//!
//! Positive example — a preview consumer holding only `&dyn HoverPreviewPort` can resolve theme
//! configuration, persist zoom steps, copy snippets, and surface toasts:
//!
//! ```no_run
//! use cbx_domain::ClipboardPayload;
//! use cbx_ui_core::view_ports::HoverPreviewPort;
//!
//! fn drive_hover_preview(port: &dyn HoverPreviewPort) {
//!     let _cfg = port.snapshot_config();
//!     port.persist_hover_zoom_steps(false, 1);
//!     let _ = port.write_clipboard_with_copy_cue(&ClipboardPayload::Text {
//!         plain: "preview".to_owned(),
//!     });
//!     port.push_toast("copied".to_owned());
//! }
//! ```
//!
//! Negative example 1 — a preview consumer cannot shut down the engine:
//!
//! ```compile_fail,E0599
//! use cbx_ui_core::view_ports::HoverPreviewPort;
//!
//! fn try_shutdown_engine(port: &dyn HoverPreviewPort) {
//!     port.shutdown();
//! }
//! ```
//!
//! Negative example 2 — a preview consumer cannot read or unlock the credential vault:
//!
//! ```compile_fail,E0599
//! use cbx_ui_core::view_ports::HoverPreviewPort;
//!
//! fn try_access_vault(port: &dyn HoverPreviewPort) {
//!     let _ = port.vault();
//! }
//! ```
//!
//! Negative example 3 — a preview consumer cannot obtain a full `Host` handle:
//!
//! ```compile_fail,E0599
//! use cbx_ui_core::view_ports::HoverPreviewPort;
//!
//! fn try_get_full_host(port: &dyn HoverPreviewPort) {
//!     let _ = port.host();
//! }
//! ```

use std::sync::Arc;

use cbx_domain::{
    AppConfig, ClipItemId, ClipboardPayload, ClipboardXError, ScreenPixelGrid, ScreenRect,
};

/// Capabilities required by the screen color loupe popup: configuration theme, pointer button
/// edges, cursor/monitor geometry, and physical pixel sampling.
pub trait ColorLoupePort: 'static {
    /// Returns the latest immutable configuration snapshot for theme resolution.
    fn snapshot_config(&self) -> Arc<AppConfig>;
    /// Whether the primary mouse button is currently held down.
    fn is_left_mouse_button_down(&self) -> bool;
    /// Whether any mouse button is currently held down.
    fn is_any_mouse_button_down(&self) -> bool;
    /// Samples a pixel grid centered at the current OS cursor.
    fn sample_cursor_pixel_grid(&self, radius: u32) -> Option<ScreenPixelGrid>;
    /// Samples a pixel grid at an explicit physical screen position.
    fn sample_screen_pixel_grid(&self, x: i32, y: i32, radius: u32) -> Option<ScreenPixelGrid>;
    /// Returns the monitor work area containing the physical point, if any.
    fn monitor_work_area_at(&self, x: i32, y: i32) -> Option<ScreenRect>;
    /// Returns the scale factor of the monitor containing the physical point, if any.
    fn monitor_scale_factor_at(&self, x: i32, y: i32) -> Option<f32>;
}

/// Capabilities required by the tray context menu: theme configuration and pause/ignore state.
pub trait TrayMenuPort: 'static {
    /// Returns the latest immutable configuration snapshot for theme resolution.
    fn snapshot_config(&self) -> Arc<AppConfig>;
    /// Whether clipboard capture is currently paused.
    fn is_paused(&self) -> bool;
    /// Whether the next clipboard copy is armed to be ignored.
    fn is_ignore_next_copy_armed(&self) -> bool;
}

/// Capabilities required by the standalone external right-click context menu window.
pub trait ContextMenuPort: 'static {
    /// Returns the latest immutable configuration snapshot for theme and UI scale resolution.
    fn snapshot_config(&self) -> Arc<AppConfig>;
}

/// Capabilities required by always-on-top desktop pin stickers: theme configuration and
/// clipboard copy/paste triggers.
pub trait PinStickerPort: 'static {
    /// Returns the latest immutable configuration snapshot for theme and default opacity.
    fn snapshot_config(&self) -> Arc<AppConfig>;
    /// Executes a clipboard paste or copy-only operation for a pinned clip item.
    fn execute_paste(
        &self,
        id: ClipItemId,
        plain_only: bool,
        copy_only: bool,
    ) -> Result<(), ClipboardXError>;
    /// Writes a derived text snippet or OCR payload directly to the clipboard with copy feedback.
    fn write_clipboard_with_copy_cue(
        &self,
        payload: &ClipboardPayload,
    ) -> Result<(), ClipboardXError>;
    /// Triggers on-demand OCR extraction for a pinned image clip item.
    fn trigger_ocr_now(&self, id: ClipItemId);
}

/// Capabilities required by the pooled hover preview popup: theme/zoom settings, pointer/focus
/// probes, silent snippet copying, feedback toasts, local timezone formatting, and safe OS links.
pub trait HoverPreviewPort: 'static {
    /// Returns the latest immutable configuration snapshot for theme, masking, and zoom defaults.
    fn snapshot_config(&self) -> Arc<AppConfig>;
    /// Persists hover preview wheel zoom steps for image or non-image content.
    fn persist_hover_zoom_steps(&self, is_image: bool, steps: i32);
    /// Returns the current physical OS cursor position, when available.
    fn cursor_screen_pos(&self) -> Option<(i32, i32)>;
    /// Returns `true` when ClipboardX itself currently owns OS foreground focus.
    fn is_own_process_foreground(&self) -> bool;
    /// Returns `true` while the primary mouse button is held down.
    fn is_left_mouse_button_down(&self) -> bool;
    /// Returns whether the OS cursor currently lies over the main panel window.
    fn is_cursor_over_main_window(&self) -> Option<bool>;
    /// Writes a copied snippet from the preview card to the clipboard with copy feedback.
    fn write_clipboard_with_copy_cue(
        &self,
        payload: &ClipboardPayload,
    ) -> Result<(), ClipboardXError>;
    /// Surfaces a non-blocking status toast in the shell.
    fn push_toast(&self, message: String);
    /// Returns the local timezone offset from UTC in seconds for timestamp card formatting.
    fn local_utc_offset_seconds(&self) -> i32;
    /// Opens an external HTTP(S) URL in the default browser.
    fn open_external_url(&self, url: &str) -> Result<(), ClipboardXError>;
    /// Reveals a local file path in the OS file manager.
    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), ClipboardXError>;
}
