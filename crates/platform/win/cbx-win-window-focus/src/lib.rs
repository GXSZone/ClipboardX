#![allow(unsafe_code)]

//! Windows Win32 foreground focus tracking, UAC target elevation probing, native text caret
//! discovery, fullscreen app detection, and hover-preview / custom tray popup coordination.

use cbx_model::{
    ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, ScreenRect,
};
use cbx_plat_window_focus::WindowFocusBackend;

#[cfg(target_os = "windows")]
mod foreground;
#[cfg(target_os = "windows")]
mod popups;

/// Windows native implementation of [`WindowFocusBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinWindowFocusBackend;

impl WinWindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
impl WindowFocusBackend for WinWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        foreground::query_active_window_info()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        foreground::capture_foreground_window()
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        foreground::restore_foreground_window(token)
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_foreground_window(token)
    }

    fn is_foreground_target_elevated(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_foreground_target_elevated(token)
    }

    fn is_own_process_foreground(&self) -> bool {
        foreground::is_own_process_foreground()
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        foreground::list_running_desktop_apps()
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        foreground::foreground_caret_screen_rect()
    }

    fn is_fullscreen_app_active(&self) -> bool {
        foreground::is_fullscreen_app_active()
    }

    fn register_hover_preview_window(&self) {
        popups::register_hover_preview_window();
    }

    fn reset_hover_preview_window(&self) {
        popups::reset_hover_preview_window();
    }

    fn register_tray_popup_window(&self) {
        popups::register_tray_popup_window();
    }

    fn reset_tray_popup_window(&self) {
        popups::reset_tray_popup_window();
    }

    fn configure_transient_popup_window(
        &self,
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        popups::configure_transient_popup_window(
            phys_anchor_x,
            phys_anchor_y,
            phys_visual_w,
            phys_visual_h,
            phys_shadow_margin,
        );
    }

    fn position_hover_preview_popup(&self, placement: HoverPopupPlacement) -> bool {
        popups::position_hover_preview_popup(placement)
    }

    fn hide_hover_preview_popup(&self) {
        popups::hide_hover_preview_popup();
    }

    fn activate_hover_preview_popup(&self) {
        popups::activate_hover_preview_popup();
    }

    fn restore_main_window_focus_from_hover_preview(&self) {
        popups::restore_main_window_focus_from_hover_preview();
    }

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        popups::is_cursor_over_main_window()
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        popups::is_cursor_over_hover_preview()
    }

    fn is_cursor_over_tray_menu(&self) -> Option<bool> {
        popups::is_cursor_over_tray_menu()
    }
}

#[cfg(not(target_os = "windows"))]
impl WindowFocusBackend for WinWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }

    fn restore_foreground_window(
        &self,
        _token: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows focus backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn is_foreground_window(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_foreground_target_elevated(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_own_process_foreground(&self) -> bool {
        false
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        Vec::new()
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn is_fullscreen_app_active(&self) -> bool {
        false
    }

    fn register_hover_preview_window(&self) {}

    fn reset_hover_preview_window(&self) {}

    fn register_tray_popup_window(&self) {}

    fn reset_tray_popup_window(&self) {}

    fn configure_transient_popup_window(
        &self,
        _phys_anchor_x: i32,
        _phys_anchor_y: i32,
        _phys_visual_w: i32,
        _phys_visual_h: i32,
        _phys_shadow_margin: i32,
    ) {
    }

    fn position_hover_preview_popup(&self, _placement: HoverPopupPlacement) -> bool {
        false
    }

    fn hide_hover_preview_popup(&self) {}

    fn activate_hover_preview_popup(&self) {}

    fn restore_main_window_focus_from_hover_preview(&self) {}

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        None
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        None
    }

    fn is_cursor_over_tray_menu(&self) -> Option<bool> {
        None
    }
}
