//! Pure-safe Linux native Wayland [`WindowFrameBackend`] and [`WindowFocusBackend`] implementations.
//!
//! Under native Wayland, the compositor owns global window placement and focus arbitration.
//! When the optional GNOME Shell companion bridge (`org.clipboardx.GnomeBridge`) is active,
//! foreground application metadata, fullscreen detection, own-window focus checks, and running
//! desktop application lists are queried live over the local D-Bus session bus; otherwise these
//! operations degrade cleanly to `None`, `false`, or `Err(PlatformError::Unsupported)` without
//! panicking or reporting false success.

use cbx_model::{
    ActiveWindowInfo, BASE_DPI, ForegroundWindowToken, HoverPopupPlacement, PlatformError,
    ScreenPoint, ScreenRect, WindowResizeEdge, WindowRole,
};
use cbx_platform_shared::{WindowFocusBackend, WindowFrameBackend};
use cbx_platform_shared::{global_window_chrome, global_window_roles};

/// Isolated pure-safe Linux native Wayland window framing backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxWaylandWindowFrameBackend;

impl LinuxWaylandWindowFrameBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Isolated pure-safe Linux native Wayland foreground focus and auxiliary popup backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxWaylandWindowFocusBackend;

impl LinuxWaylandWindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl WindowFrameBackend for LinuxWaylandWindowFrameBackend {
    fn remember_main_window(&self) {}

    fn reset_main_window(&self) {
        global_window_roles().unregister(WindowRole::Main);
    }

    fn set_main_window_topmost(&self, _topmost: bool) {}

    fn set_main_window_visible(&self, _visible: bool) -> bool {
        false
    }

    fn set_main_window_capture_protection(&self, enabled: bool) -> bool {
        global_window_chrome().set_desired_capture_protection(enabled);
        false
    }

    fn bring_main_window_to_front(&self, _keep_topmost: bool) {}

    fn configure_custom_shadow_window(&self, phys_shadow_margin: i32, phys_corner_radius: i32) {
        global_window_chrome().record_main_chrome(phys_shadow_margin, phys_corner_radius, BASE_DPI);
    }

    fn configure_pin_sticker_window(&self) {}

    fn begin_native_window_drag(&self) {}

    fn begin_native_window_resize(&self, _edge: WindowResizeEdge) {}

    fn main_window_visual_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn move_main_window_visual_to(&self, _phys_visual_x: i32, _phys_visual_y: i32) -> bool {
        false
    }

    fn apply_main_window_visual_bounds(
        &self,
        _phys_vis_x: i32,
        _phys_vis_y: i32,
        _phys_vis_w: i32,
        _phys_vis_h: i32,
        _topmost: Option<bool>,
    ) -> bool {
        false
    }

    fn predict_clamped_visual_origin(
        &self,
        _phys_visual_width: i32,
        _phys_visual_height: i32,
        _preferred_visual_origin: Option<ScreenPoint>,
        _phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        None
    }

    fn resize_main_window_clamped(
        &self,
        _phys_visual_width: i32,
        _phys_visual_height: i32,
        _preferred_visual_origin: Option<ScreenPoint>,
        _phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        None
    }

    fn flush_main_window_paint(&self) {}

    fn begin_atomic_window_transition(
        &self,
        _phys_vis_x: i32,
        _phys_vis_y: i32,
        _phys_vis_w: i32,
        _phys_vis_h: i32,
        _flush_before_capture: bool,
    ) -> bool {
        false
    }

    fn finish_atomic_window_transition(&self, _wait_vsync: bool) {}
}

impl WindowFocusBackend for LinuxWaylandWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        #[cfg(target_os = "linux")]
        if let Some(rec) = crate::ffi::gnome_bridge::gnome_bridge_query_active_window() {
            return crate::ffi::gnome_bridge::map_gnome_active_window(&rec);
        }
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
            "Wayland compositor forbids external window focus restoration".to_owned(),
        ))
    }

    fn is_foreground_window(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_own_process_foreground(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(rec) = crate::ffi::gnome_bridge::gnome_bridge_query_active_window() {
            return crate::ffi::gnome_bridge::is_own_clipboardx_window(&rec, std::process::id());
        }
        false
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            crate::ffi::gnome_bridge::gnome_bridge_list_running_apps()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn is_fullscreen_app_active(&self) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(rec) = crate::ffi::gnome_bridge::gnome_bridge_query_active_window() {
            return rec.is_fullscreen;
        }
        false
    }

    fn register_hover_preview_window(&self) {}

    fn reset_hover_preview_window(&self) {
        global_window_roles().unregister(WindowRole::HoverPreview);
        global_window_chrome().set_hover_card_rect_phys(None);
    }

    fn register_tray_popup_window(&self) {}

    fn reset_tray_popup_window(&self) {
        global_window_roles().unregister(WindowRole::TrayMenu);
        global_window_chrome().set_tray_shadow_margin_phys(0);
    }

    fn configure_transient_popup_window(
        &self,
        _phys_anchor_x: i32,
        _phys_anchor_y: i32,
        _phys_visual_w: i32,
        _phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        global_window_chrome().set_tray_shadow_margin_phys(phys_shadow_margin);
    }

    fn position_hover_preview_popup(&self, _placement: HoverPopupPlacement) -> bool {
        false
    }

    fn hide_hover_preview_popup(&self) {
        global_window_chrome().set_hover_card_rect_phys(None);
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_window_frame_records_chrome_and_reports_honest_compositor_limits() {
        let frame = LinuxWaylandWindowFrameBackend::new();
        frame.configure_custom_shadow_window(12, 16);
        assert_eq!(global_window_chrome().main_shadow_margin_phys(BASE_DPI), 12);
        assert_eq!(global_window_chrome().main_corner_radius_phys(BASE_DPI), 16);
        assert!(!frame.set_main_window_capture_protection(true));
        assert!(global_window_chrome().desired_capture_protection());
        assert!(!frame.set_main_window_visible(true));
        assert_eq!(frame.main_window_visual_rect(), None);
        assert_eq!(frame.main_window_visual_origin(), None);
        assert!(!frame.move_main_window_visual_to(100, 100));
        assert!(!frame.apply_main_window_visual_bounds(0, 0, 400, 500, Some(true)));
        assert_eq!(
            frame.predict_clamped_visual_origin(400, 500, Some((50, 50)), 8),
            None
        );
        assert_eq!(
            frame.resize_main_window_clamped(400, 500, Some((50, 50)), 8),
            None
        );
        assert!(!frame.begin_atomic_window_transition(0, 0, 400, 500, true));
    }

    #[test]
    fn wayland_window_focus_never_fakes_focus_restoration_or_global_coordinates() {
        let focus = LinuxWaylandWindowFocusBackend::new();
        assert_eq!(
            focus.query_active_window_info(),
            ActiveWindowInfo::default()
        );
        assert_eq!(focus.capture_foreground_window(), None);
        assert!(matches!(
            focus.restore_foreground_window(ForegroundWindowToken(99)),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(!focus.is_foreground_window(ForegroundWindowToken(99)));
        assert!(!focus.is_own_process_foreground());
        assert!(focus.list_running_desktop_apps().is_empty());
        assert_eq!(focus.foreground_caret_screen_rect(), None);
        assert!(!focus.is_fullscreen_app_active());
        assert_eq!(focus.is_cursor_over_main_window(), None);
        assert_eq!(focus.is_cursor_over_hover_preview(), None);
        assert_eq!(focus.is_cursor_over_tray_menu(), None);
        assert!(!focus.position_hover_preview_popup(HoverPopupPlacement {
            phys_canvas_w: 320,
            phys_canvas_h: 240,
            phys_card_w: 300,
            phys_card_h: 220,
            phys_card_radius: 12,
            phys_shadow_margin: 0,
            phys_row_center_y: 120,
            gap_phys: 8,
        }));
    }
}
