#![forbid(unsafe_code)]

//! Pure-safe cross-platform desktop facade for ClipboardX.
//!
//! All OS-specific FFI lives exclusively inside the target-gated OS backend crates
//! (`clipboardx-platform-win`, `clipboardx-platform-macos`, `clipboardx-platform-linux`) behind
//! the six orthogonal traits defined in `clipboardx-platform-shared`. This crate forwards those
//! capabilities safely and hosts cross-platform clipboard watching, privacy gating, hotkey
//! orchestration, credential autofill, tray, and startup services.

use std::io;
use std::path::{Path, PathBuf};

use clipboardx_model::{ForegroundWindowToken, PlatformCapabilities, PlatformError, SimulatedKey};
pub use clipboardx_platform_shared::{
    ActiveNativeDragGuard, ActiveWindowInfo, DROPFILES_HEADER_BYTES, DisplayBackend, DragBackend,
    FocusBackend, HoverPopupPlacement, InputBackend, NATIVE_DRAG_STALE_TIMEOUT_MS, NativeDragData,
    NativeDragOutcome, PasteShortcut, PlatformBackend, ScreenPoint, ScreenRect, SystemBackend,
    WindowBackend, WindowResizeEdge, WindowRole, WindowRoleRegistry, cleanup_stale_temp_drag_pngs,
    cleanup_temp_drag_dir_older_than, clipboard_read_backoff_ms_for_app, encode_drop_files,
    encode_unicode_text, encode_uri_list, has_delay_saving_format, is_heavy_deferred_design_format,
    is_http_url, is_native_drag_active, is_private_browser_window_title,
    preferred_paste_shortcut_for_app, rect_covers_display, temp_drag_dir, write_temp_drag_png,
    write_temp_drag_png_in,
};

pub mod autofill;
pub mod bridge;
pub mod clipboard;
pub mod hotkey;
pub mod privacy;
pub mod startup;
pub mod tray;
pub mod wakeup;

pub use autofill::{AutofillAction, ClipboardRestoreGuard, execute_account_autofill};
pub use bridge::{DesktopPlatformBridge, restore_and_verify_foreground};
pub use clipboard::{
    ClipboardWatcherHandle, MAX_CLIP_TEXT_BYTES, is_supported_image_file_path,
    load_image_file_as_png_bytes, normalize_html_for_clipboard_write,
    single_image_file_path_from_payload, start_clipboard_watcher, sync_resume_baseline,
};
pub use hotkey::{
    CapturedHotkeyEvent, HotkeyCaptureGuard, HotkeyService, HotkeyTriggerStateMachine,
    TriggerOutcome, is_reserved_system_hotkey, parse_hotkey, start_hotkey_capture,
};
pub use privacy::{CaptureGate, SelfWriteSuppressor};
pub use startup::{resolve_autostart_executable_path, sync_launch_at_startup};
pub use tray::{TrayAction, TrayService};
pub use wakeup::{
    SingleInstanceWakeup, clear_stale_single_instance_wakeup, poll_single_instance_wakeup,
    send_single_instance_wakeup,
};

#[cfg(target_os = "windows")]
type ActiveBackend = clipboardx_platform_win::WindowsBackend;

#[cfg(target_os = "macos")]
type ActiveBackend = clipboardx_platform_macos::MacOsBackend;

#[cfg(target_os = "linux")]
type ActiveBackend = clipboardx_platform_linux::LinuxBackend;

const _: fn() = clipboardx_platform_shared::assert_platform_backend_contract::<ActiveBackend>;

// ============================================================================
// System, Capabilities & Updater Primitives (`SystemBackend`)
// ============================================================================

/// RAII OS-level single-instance lock handle released automatically on drop.
pub struct SingleInstanceHandle {
    inner: <ActiveBackend as SystemBackend>::SingleInstanceHandle,
}

impl Drop for SingleInstanceHandle {
    fn drop(&mut self) {
        ActiveBackend::release_single_instance(&mut self.inner);
    }
}

/// Attempts to claim the per-user ClipboardX single-instance lock.
/// Returns `None` if another ClipboardX process is already running in this user session.
pub fn try_acquire_single_instance() -> Option<SingleInstanceHandle> {
    ActiveBackend::try_acquire_single_instance().map(|inner| SingleInstanceHandle { inner })
}

/// Probes the live desktop capability matrix for the active OS session.
pub fn detect_capabilities() -> PlatformCapabilities {
    ActiveBackend::detect_capabilities()
}

/// Convenience alias returning the live desktop capability matrix for the active OS session.
pub fn capabilities() -> PlatformCapabilities {
    detect_capabilities()
}

/// Checks whether the OS clipboard currently carries a confidential/password-manager marker.
pub fn has_confidential_clipboard_marker() -> bool {
    ActiveBackend::has_confidential_clipboard_marker()
}

/// Checks whether the OS clipboard currently carries Microsoft Word deferred link-object markers
/// whose eager image/PDF materialization can hang Word (macOS Maccy #613/#770).
pub fn has_deferred_word_link_object() -> bool {
    ActiveBackend::has_deferred_word_link_object()
}

/// Returns `true` when OS-level Secure Event Input is currently enabled
/// (e.g. macOS password input fields or terminal Secure Keyboard Entry).
pub fn is_secure_event_input_enabled() -> bool {
    ActiveBackend::is_secure_event_input_enabled()
}

/// Returns the monotonic OS clipboard change sequence number when supported
/// (Windows `GetClipboardSequenceNumber` / macOS `NSPasteboard.changeCount`).
pub fn clipboard_sequence_number() -> Option<u64> {
    ActiveBackend::clipboard_sequence_number()
}

/// Returns the local timezone offset relative to UTC in seconds (e.g. `+28800` for `UTC+08:00`).
pub fn local_timezone_offset_seconds() -> i32 {
    ActiveBackend::local_utc_offset_seconds()
}

/// Returns the local timezone offset relative to UTC in seconds (e.g. `+28800` for `UTC+08:00`).
pub fn local_utc_offset_seconds() -> i32 {
    local_timezone_offset_seconds()
}

/// Hints the OS to trim idle working-set pages while the app rests in capsule or tray standby.
pub fn trim_process_working_set() {
    ActiveBackend::trim_process_working_set();
}

/// Atomically exchanges two directories on the same filesystem/volume.
pub fn atomic_swap_directories(a: &Path, b: &Path) -> io::Result<()> {
    ActiveBackend::atomic_swap_directories(a, b)
}

/// Displays a blocking OS-native confirmation dialog and returns `true` when confirmed.
pub fn show_native_confirm_dialog(
    title: &str,
    message: &str,
    confirm_label: &str,
) -> io::Result<bool> {
    ActiveBackend::show_native_confirm_dialog(title, message, confirm_label)
}

/// Safely opens an `http://` or `https://` URL in the user's default OS web browser.
pub fn open_external_url(url: &str) -> Result<(), PlatformError> {
    ActiveBackend::open_external_url(url)
}

/// Reveals a local file or directory inside the operating system's native file manager.
pub fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError> {
    ActiveBackend::reveal_file_in_os(raw_path)
}

// ============================================================================
// Focus & Target Verification (`FocusBackend`)
// ============================================================================

/// Queries metadata about the currently focused foreground desktop application.
pub fn foreground_window_info() -> ActiveWindowInfo {
    ActiveBackend::query_active_window_info()
}

/// Queries metadata about the currently focused foreground desktop application.
pub fn query_active_window_info() -> ActiveWindowInfo {
    foreground_window_info()
}

/// Captures an opaque token representing the currently focused external OS window.
pub fn capture_foreground_window() -> Option<ForegroundWindowToken> {
    ActiveBackend::capture_foreground_window()
}

/// Restores keyboard input focus to a previously captured OS window token.
pub fn restore_foreground_window(token: ForegroundWindowToken) -> Result<(), PlatformError> {
    ActiveBackend::restore_foreground_window(token)
}

/// Verifies whether `token` is genuinely the active OS foreground window prior to pasting.
pub fn is_foreground_window(token: ForegroundWindowToken) -> bool {
    ActiveBackend::is_foreground_window(token)
}

/// Returns `true` when `token` belongs to a higher-privilege (UAC-elevated) process
/// that blocks synthetic input from this unprivileged process.
pub fn is_foreground_target_elevated(token: ForegroundWindowToken) -> bool {
    ActiveBackend::is_foreground_target_elevated(token)
}

/// Returns `true` when the currently focused OS foreground window belongs to this process.
pub fn is_own_process_foreground() -> bool {
    ActiveBackend::is_own_process_foreground()
}

/// Lists deduplicated display/executable names of currently running desktop applications.
pub fn list_running_desktop_apps() -> Vec<String> {
    ActiveBackend::list_running_desktop_apps()
}

/// Queries the foreground native text caret rectangle in physical screen pixels, if available.
pub fn foreground_caret_screen_rect() -> Option<ScreenRect> {
    ActiveBackend::foreground_caret_screen_rect()
}

/// Queries the foreground native text caret anchor rectangle in physical screen pixels.
pub fn caret_anchor_screen_rect() -> Option<ScreenRect> {
    foreground_caret_screen_rect()
}

/// Returns `true` when another process currently owns a fullscreen window
/// (game, video, or presentation mode) so floating overlays can stay out of the way.
pub fn is_fullscreen_app_active() -> bool {
    ActiveBackend::is_fullscreen_app_active()
}

// ============================================================================
// Input & Hardware Key/Pointer Polling (`InputBackend`)
// ============================================================================

/// Sends an OS-native atomic paste chord (`Ctrl+V` / `Cmd+V`) when supported.
pub fn send_native_paste() -> Option<Result<(), PlatformError>> {
    ActiveBackend::send_native_paste()
}

/// Sends an OS-native atomic paste chord for the requested [`PasteShortcut`] (`PrimaryV` or
/// `CtrlShiftV`) when supported.
pub fn send_native_paste_with_shortcut(
    shortcut: PasteShortcut,
) -> Option<Result<(), PlatformError>> {
    ActiveBackend::send_native_paste_with_shortcut(shortcut)
}

/// Sends an OS-native atomic single-key tap (`Tab` / `Enter`) when supported.
pub fn send_native_key_tap(key: SimulatedKey) -> Option<Result<(), PlatformError>> {
    ActiveBackend::send_native_key_tap(key)
}

/// Checks whether OS Accessibility permission is granted for synthetic input injection.
pub fn has_accessibility_permission() -> bool {
    ActiveBackend::is_accessibility_trusted()
}

/// Checks whether OS Accessibility permission is granted for synthetic input injection.
pub fn is_accessibility_trusted() -> bool {
    has_accessibility_permission()
}

/// Polls whether the modifier keys specified in `hotkey_spec` are physically held down.
pub fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool {
    ActiveBackend::is_hotkey_modifier_held(hotkey_spec)
}

/// Polls whether the non-modifier trigger key in `hotkey_spec` is physically held down.
pub fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool {
    ActiveBackend::is_hotkey_main_key_held(hotkey_spec)
}

/// Polls whether either the modifier keys or the main trigger key of `hotkey_spec` is held.
pub fn is_hotkey_any_key_held(hotkey_spec: &str) -> bool {
    is_hotkey_modifier_held(hotkey_spec) || is_hotkey_main_key_held(hotkey_spec)
}

/// Returns `true` if any physical modifier key (`Ctrl`, `Alt`, `Shift`, `Win`/`Cmd`) is held.
pub fn are_any_modifiers_held() -> bool {
    ActiveBackend::are_any_modifiers_held()
}

/// Returns whether the primary (left) physical mouse button is currently held down.
pub fn is_left_mouse_button_down() -> bool {
    ActiveBackend::is_left_mouse_button_down()
}

/// Returns whether any physical mouse button (left, right, or middle) is currently held down.
pub fn is_any_mouse_button_down() -> bool {
    ActiveBackend::is_any_mouse_button_down()
}

/// Returns whether any physical mouse button is currently held down.
pub fn is_physical_mouse_button_down() -> bool {
    is_any_mouse_button_down()
}

/// Returns whether the physical `Escape` key is currently held down.
pub fn is_physical_escape_down() -> bool {
    ActiveBackend::is_hotkey_main_key_held("Escape")
}

/// Returns whether the physical `Ctrl+V` chord is currently held down.
pub fn is_physical_ctrl_v_down() -> bool {
    ActiveBackend::is_hotkey_modifier_held("Ctrl+V")
        && ActiveBackend::is_hotkey_main_key_held("Ctrl+V")
}

/// Returns whether the physical `Return`/`Enter` key is currently held down.
pub fn is_physical_return_down() -> bool {
    ActiveBackend::is_hotkey_main_key_held("Return")
}

/// Returns whether a physical `Shift` modifier key is currently held down.
pub fn is_physical_shift_down() -> bool {
    // Include a dummy main key token so backends using `parse_hotkey_spec` evaluate `mods.shift`.
    ActiveBackend::is_hotkey_modifier_held("Shift+A")
}

// ============================================================================
// Own-Window Management & Atomic Transitions (`WindowBackend`)
// ============================================================================

/// Records the active native window handle belonging to the main floating panel.
pub fn remember_own_window_hwnd() {
    ActiveBackend::remember_own_window_hwnd();
}

/// Clears the cached main floating panel handle and attached subclass/observer state.
pub fn reset_own_window_hwnd() {
    ActiveBackend::reset_own_window_hwnd();
}

/// Registers the active native window handle under `WindowRole::HoverPreview`.
pub fn register_hover_preview_hwnd() {
    ActiveBackend::register_hover_preview_hwnd();
}

/// Clears the cached hover preview popup handle when the preview window is destroyed.
pub fn reset_hover_preview_popup_hwnd() {
    ActiveBackend::reset_hover_preview_popup_hwnd();
}

/// Registers the active native window handle under `WindowRole::TrayMenu`.
pub fn register_tray_popup_hwnd() {
    ActiveBackend::register_tray_popup_hwnd();
}

/// Clears the cached transient tray popup handle when the tray menu closes.
pub fn reset_transient_popup_hwnd() {
    ActiveBackend::reset_transient_popup_hwnd();
}

/// Updates the always-on-top z-order of the main floating window without stealing focus.
pub fn set_own_window_topmost(topmost: bool) {
    ActiveBackend::set_own_window_topmost(topmost);
}

/// Enables or disables OS-level screen-capture / screen-sharing exclusion on the main window.
/// Returns `true` when applied to a live native window, or `false` when unsupported or unavailable.
pub fn set_own_window_capture_protection(enabled: bool) -> bool {
    ActiveBackend::set_own_window_capture_protection(enabled)
}

/// Raises the main floating window to the visual front and requests foreground activation.
pub fn bring_own_window_to_front(keep_topmost: bool) {
    ActiveBackend::bring_own_window_to_front(keep_topmost);
}

/// Configures custom transparent shadow margins and rounded-corner hit-test pass-through.
pub fn configure_custom_shadow_window(phys_shadow_margin: i32, phys_corner_radius: i32) {
    ActiveBackend::configure_custom_shadow_window(phys_shadow_margin, phys_corner_radius);
}

/// Configures and positions a transient popup window (e.g. tray menu) beside an anchor point.
pub fn configure_transient_popup_window(
    phys_anchor_x: i32,
    phys_anchor_y: i32,
    phys_visual_w: i32,
    phys_visual_h: i32,
    phys_shadow_margin: i32,
) {
    ActiveBackend::configure_transient_popup_window(
        phys_anchor_x,
        phys_anchor_y,
        phys_visual_w,
        phys_visual_h,
        phys_shadow_margin,
    );
}

/// Configures an active desktop pin-sticker window without touching other window roles.
pub fn configure_pin_sticker_window() {
    ActiveBackend::configure_pin_sticker_window();
}

/// Initiates an OS-native borderless window drag on the currently active window.
pub fn begin_native_window_drag() {
    ActiveBackend::begin_native_window_drag();
}

/// Sets interactive drag-resize visual bounds `(min_w, min_h, max_w, max_h)` in physical pixels
/// for the upcoming user border-resize drag; resets automatically when the drag ends.
pub fn set_own_window_resize_bounds(
    min_vis_w: i32,
    min_vis_h: i32,
    max_vis_w: i32,
    max_vis_h: i32,
) {
    ActiveBackend::set_own_window_resize_bounds(min_vis_w, min_vis_h, max_vis_w, max_vis_h);
}

/// Initiates an OS-native borderless window resize from the specified edge or corner.
pub fn begin_native_window_resize(edge: WindowResizeEdge) {
    ActiveBackend::begin_native_window_resize(edge);
}

/// Returns the physical screen visual rect `(l, t, r, b)` of the main floating window.
pub fn own_window_visual_rect() -> Option<ScreenRect> {
    ActiveBackend::own_window_visual_rect()
}

/// Returns the physical screen visual top-left origin `(x, y)` of the main floating window.
pub fn own_window_visual_origin() -> Option<ScreenPoint> {
    ActiveBackend::own_window_visual_origin()
}

/// Moves the main floating window's visual top-left corner directly to `(phys_visual_x, phys_visual_y)`.
pub fn move_own_window_visual_to(phys_visual_x: i32, phys_visual_y: i32) -> bool {
    ActiveBackend::move_own_window_visual_to(phys_visual_x, phys_visual_y)
}

/// Atomically applies exact physical visual bounds and optional topmost state without stealing focus.
pub fn apply_own_window_visual_bounds(
    phys_vis_x: i32,
    phys_vis_y: i32,
    phys_vis_w: i32,
    phys_vis_h: i32,
    topmost: Option<bool>,
) -> bool {
    ActiveBackend::apply_own_window_visual_bounds(
        phys_vis_x, phys_vis_y, phys_vis_w, phys_vis_h, topmost,
    )
}

/// Predicts the settled clamped visual origin for a resize without mutating the native window.
pub fn predict_clamped_visual_origin(
    phys_visual_width: i32,
    phys_visual_height: i32,
    preferred_visual_origin: Option<ScreenPoint>,
    phys_edge_margin: i32,
) -> Option<ScreenPoint> {
    ActiveBackend::predict_clamped_visual_origin(
        phys_visual_width,
        phys_visual_height,
        preferred_visual_origin,
        phys_edge_margin,
    )
}

/// Atomically resizes the main floating window while clamping its visual box inside the monitor work area.
pub fn resize_own_window_clamped(
    phys_visual_width: i32,
    phys_visual_height: i32,
    preferred_visual_origin: Option<ScreenPoint>,
    phys_edge_margin: i32,
) -> Option<ScreenPoint> {
    ActiveBackend::resize_own_window_clamped(
        phys_visual_width,
        phys_visual_height,
        preferred_visual_origin,
        phys_edge_margin,
    )
}

/// Forces an immediate synchronous paint of the main window when supported by the OS.
pub fn flush_own_window_paint() {
    ActiveBackend::flush_own_window_paint();
}

/// RAII guard for a zero-tear atomic window reposition/resize handoff.
#[derive(Debug)]
pub struct AtomicWindowTransitionGuard {
    active: bool,
}

impl AtomicWindowTransitionGuard {
    /// Returns `true` when the native freeze curtain and compositor cloak are actively engaged.
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Completes the atomic handoff after reposition/resize and paint, waiting for vsync latch.
    pub fn finish_after_paint(mut self) {
        if self.active {
            self.active = false;
            ActiveBackend::finish_atomic_window_transition(true);
        }
    }
}

impl Drop for AtomicWindowTransitionGuard {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            ActiveBackend::finish_atomic_window_transition(false);
        }
    }
}

/// Begins a zero-tear atomic window reposition/resize transition and returns an RAII guard.
pub fn begin_atomic_window_transition(
    phys_vis_x: i32,
    phys_vis_y: i32,
    phys_vis_w: i32,
    phys_vis_h: i32,
    flush_before_capture: bool,
) -> AtomicWindowTransitionGuard {
    let active = ActiveBackend::begin_atomic_window_transition(
        phys_vis_x,
        phys_vis_y,
        phys_vis_w,
        phys_vis_h,
        flush_before_capture,
    );
    AtomicWindowTransitionGuard { active }
}

/// Configures and positions the non-activating hover preview popup beside the main panel.
/// Returns `true` if placed on the left, `false` if placed on the right.
pub fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
    ActiveBackend::position_hover_preview_popup(placement)
}

/// Hides the cached hover preview popup immediately without destroying its OS window.
pub fn hide_hover_preview_popup() {
    ActiveBackend::hide_hover_preview_popup();
}

/// Activates the visible hover preview popup in-place when this process is foreground.
pub fn activate_hover_preview_popup() {
    ActiveBackend::activate_hover_preview_popup();
}

/// Smoothly restores OS foreground focus from the hover preview popup back to the main panel.
pub fn restore_main_window_focus_from_hover_preview() {
    ActiveBackend::restore_main_window_focus_from_hover_preview();
}

/// Returns whether the OS cursor currently lies inside the main floating window bounds.
pub fn is_cursor_over_own_window() -> Option<bool> {
    ActiveBackend::is_cursor_over_own_window()
}

/// Returns whether the OS cursor currently lies inside the interactive hover preview card.
pub fn is_cursor_over_hover_preview() -> Option<bool> {
    ActiveBackend::is_cursor_over_hover_preview()
}

/// Returns whether the OS cursor currently lies inside the visible custom tray menu card
/// (excluding any outer transparent shadow margin).
pub fn is_cursor_over_tray_menu() -> Option<bool> {
    ActiveBackend::is_cursor_over_tray_menu()
}

// ============================================================================
// Multi-Monitor Display Geometry (`DisplayBackend`)
// ============================================================================

/// Returns the current OS cursor `(x, y)` coordinates in physical screen pixels.
pub fn cursor_screen_pos() -> Option<ScreenPoint> {
    ActiveBackend::cursor_screen_pos()
}

/// Returns the current OS cursor vertical coordinate `y` in physical screen pixels.
pub fn cursor_screen_y() -> Option<i32> {
    ActiveBackend::cursor_screen_y()
}

/// Returns the physical monitor work area hosting the main floating window.
pub fn own_window_monitor_work_area() -> Option<ScreenRect> {
    ActiveBackend::own_window_monitor_work_area()
}

/// Returns the physical monitor work area hosting the current OS mouse cursor.
pub fn cursor_monitor_work_area() -> Option<ScreenRect> {
    ActiveBackend::cursor_monitor_work_area()
}

/// Returns the physical monitor work area containing or nearest to `(phys_x, phys_y)`.
pub fn monitor_work_area_at(phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
    ActiveBackend::monitor_work_area_at(phys_x, phys_y)
}

/// Returns the physical work areas of all active desktop monitors.
pub fn all_monitor_work_areas() -> Vec<ScreenRect> {
    ActiveBackend::all_monitor_work_areas()
}

// ============================================================================
// Native Cross-Application Drag-Out (`DragBackend`)
// ============================================================================

/// Initiates an OS-native drag-and-drop operation carrying `data` to external applications.
pub fn start_native_drag(data: &NativeDragData) -> NativeDragOutcome {
    ActiveBackend::start_native_drag(data)
}

/// Initiates an OS-native file drag-and-drop operation carrying local file paths.
pub fn start_native_file_drag(paths: Vec<PathBuf>) -> NativeDragOutcome {
    ActiveBackend::start_native_drag(&NativeDragData::Files(paths))
}

/// Initiates an OS-native text drag-and-drop operation carrying plain UTF-8 text.
pub fn start_native_text_drag(text: impl Into<String>) -> NativeDragOutcome {
    ActiveBackend::start_native_drag(&NativeDragData::Text(text.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facade_capabilities_and_contract_match_active_os() {
        let caps = capabilities();
        assert_eq!(caps, detect_capabilities());

        #[cfg(target_os = "windows")]
        {
            assert_eq!(caps.session, clipboardx_model::DisplaySession::WindowsWin32);
            assert!(caps.auto_paste);
            assert!(caps.foreground_window_capture);
            assert!(caps.capture_protection_supported);
            assert!(caps.strict_os_foreground_focus);
            assert!(!caps.remember_window_on_launch);
            assert!(!caps.primary_modifier_is_command);
            assert!(!caps.uses_native_tray_menu);
            if let Some(seq) = clipboard_sequence_number() {
                assert!(seq > 0);
            }
            assert!(!has_deferred_word_link_object());
            assert!(!is_secure_event_input_enabled());
            assert!(!is_foreground_target_elevated(ForegroundWindowToken(0)));
        }

        #[cfg(target_os = "macos")]
        {
            assert_eq!(caps.session, clipboardx_model::DisplaySession::MacOsCocoa);
            assert!(caps.foreground_window_capture);
            assert!(caps.capture_protection_supported);
            assert!(!caps.strict_os_foreground_focus);
            assert!(caps.remember_window_on_launch);
            assert!(caps.primary_modifier_is_command);
            assert!(!caps.uses_native_tray_menu);
            assert!(clipboard_sequence_number().is_some());
            assert!(!is_foreground_target_elevated(ForegroundWindowToken(0)));
        }

        #[cfg(target_os = "linux")]
        {
            assert_eq!(caps.os_kind(), clipboardx_model::OsKind::Linux);
            assert!(!caps.capture_protection_supported);
            assert!(!caps.strict_os_foreground_focus);
            assert!(!caps.remember_window_on_launch);
            assert!(!caps.primary_modifier_is_command);
            assert!(caps.uses_native_tray_menu);
            assert_eq!(clipboard_sequence_number(), None);
            assert!(!has_deferred_word_link_object());
            assert!(!is_foreground_target_elevated(ForegroundWindowToken(0)));
            assert!(!set_own_window_capture_protection(true));
        }
    }

    #[test]
    fn facade_rejects_disallowed_external_urls_and_empty_paths() {
        assert!(open_external_url("javascript:alert(1)").is_err());
        assert!(open_external_url("file:///etc/passwd").is_err());
        assert!(reveal_file_in_os("   ").is_err());
    }
}
