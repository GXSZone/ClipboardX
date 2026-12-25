//! Desktop integration the views need: pointer and screen queries, color sampling, opening
//! links and files, sounds, native drag-out and window-level toggles.
use std::io;
use std::path::PathBuf;

use cbx_domain::{
    CompanionBridgeInstallReport, NativeDragBadgeVisual, NativeDragData, NativeDragOutcome,
    PlatformError, ScreenPixelGrid, ScreenPoint, ScreenRect, SoundCue,
};

/// Platform desktop operations, safe to call from any thread.
pub trait DesktopPort: Send + Sync {
    /// Pointer position in physical screen pixels.
    fn cursor_screen_pos(&self) -> Option<ScreenPoint>;
    /// Work area of the monitor containing the physical point.
    fn monitor_work_area_at(&self, x: i32, y: i32) -> Option<ScreenRect>;
    /// Scale factor of the monitor containing the physical point.
    fn monitor_scale_factor_at(&self, x: i32, y: i32) -> Option<f32>;
    /// Whether the left mouse button is held.
    fn is_left_mouse_button_down(&self) -> bool;
    /// Whether any mouse button is held.
    fn is_any_mouse_button_down(&self) -> bool;
    /// Whether screen pixels can be sampled (permission and platform support).
    fn supports_screen_color_picker(&self) -> bool;
    /// Pixels around the pointer.
    fn sample_cursor_pixel_grid(&self, radius: u32) -> Option<ScreenPixelGrid>;
    /// Pixels around a physical screen point.
    fn sample_screen_pixel_grid(&self, x: i32, y: i32, radius: u32) -> Option<ScreenPixelGrid>;
    /// Whether this process owns the foreground window.
    fn is_own_process_foreground(&self) -> bool;
    /// Whether the pointer is over the main panel, when the platform can tell.
    fn is_cursor_over_main_window(&self) -> Option<bool>;
    /// Names of running desktop applications, for per-app rules.
    fn list_running_desktop_apps(&self) -> Vec<String>;
    /// Opens `url` in the default browser.
    fn open_external_url(&self, url: &str) -> Result<(), PlatformError>;
    /// Shows `raw_path` in the file manager.
    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError>;
    /// Opens the OS Accessibility permission settings, where the platform has such a page.
    fn open_accessibility_settings(&self) -> Result<(), PlatformError>;
    /// Shows a blocking native yes/no dialog; returns whether the user confirmed.
    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool>;
    /// Plays an interface sound.
    fn play_sound_cue(&self, cue: SoundCue);
    /// Returns freed allocator pages to the OS.
    fn trim_allocator_caches(&self);
    /// Installs the desktop companion bridge (GNOME extension and similar).
    fn install_desktop_companion_bridge(
        &self,
    ) -> Result<CompanionBridgeInstallReport, PlatformError>;
    /// Whether Win+V can be taken over on this system.
    fn supports_native_win_v_takeover(&self) -> bool;
    /// Whether the Win+V takeover is active.
    fn is_native_win_v_takeover_enabled(&self) -> bool;
    /// Enables or disables the Win+V takeover.
    fn set_native_win_v_takeover(&self, enabled: bool) -> Result<(), PlatformError>;
    /// Hides the panel from screen capture; returns whether the platform applied it.
    fn set_main_window_capture_protection(&self, enabled: bool) -> bool;
    /// Lets clicks reach the panel without activating it.
    fn set_main_window_no_activate_click(&self, enabled: bool);
    /// Hands `ch`, received while focus sat outside a text field, to the platform so the search
    /// box's input method composes it with the keys typed after it; `false` means insert it.
    fn hand_off_typed_char(&self, ch: char) -> bool;
    /// Runs a native drag of `data` with an optional badge; blocks until it ends.
    fn start_native_drag_with_badge(
        &self,
        data: &NativeDragData,
        badge: Option<&NativeDragBadgeVisual>,
    ) -> NativeDragOutcome;
    /// Writes PNG bytes to a temporary file offered by a drag-out.
    fn write_temp_drag_png(&self, png_bytes: &[u8], file_stem: &str) -> io::Result<PathBuf>;
    /// Whether a native drag is running.
    fn is_native_drag_active(&self) -> bool;
}
