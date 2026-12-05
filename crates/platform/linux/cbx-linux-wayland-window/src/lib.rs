#![forbid(unsafe_code)]

//! Linux Wayland: graceful window-frame and focus adapter isolated completely from X11.
//!
//! Wayland's security model intentionally prevents clients from querying arbitrary global screen
//! coordinates, forcing always-on-top z-order across unrelated clients, reading other clients'
//! window titles, or stealing/restoring focus across applications. Every method documents and
//! upholds those protocol boundaries cleanly without panicking.

use std::sync::Mutex;

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};
use cbx_plat_window_frame::{WindowFrameBackend, WindowResizeBounds, WindowResizeEdge};

/// Explicit platform capability boundary summary for Wayland window and focus operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaylandWindowCapabilities {
    pub supports_global_coordinates: bool,
    pub supports_cross_client_focus_restore: bool,
    pub supports_capture_protection: bool,
    pub supports_external_active_window_inspection: bool,
}

/// Authoritative capability boundary constants for pure Wayland sessions.
pub const WAYLAND_WINDOW_CAPABILITIES: WaylandWindowCapabilities = WaylandWindowCapabilities {
    supports_global_coordinates: false,
    supports_cross_client_focus_restore: false,
    supports_capture_protection: false,
    supports_external_active_window_inspection: false,
};

/// Linux Wayland window frame & focus backend with explicit graceful degradation.
#[derive(Debug, Default)]
pub struct LinuxWaylandWindowBackend {
    resize_bounds: Mutex<Option<WindowResizeBounds>>,
}

impl LinuxWaylandWindowBackend {
    pub const fn new() -> Self {
        Self {
            resize_bounds: Mutex::new(None),
        }
    }

    /// Returns the last requested interactive resize bounds remembered for toolkit reference.
    pub fn last_resize_bounds(&self) -> Option<WindowResizeBounds> {
        self.resize_bounds.lock().ok().and_then(|g| *g)
    }
}

impl WindowFrameBackend for LinuxWaylandWindowBackend {
    fn remember_main_window(&self) -> Option<NativeWindowHandle> {
        // Wayland surfaces are compositor-managed and do not expose cross-client global IDs.
        None
    }

    fn reset_main_window(&self) {
        if let Ok(mut guard) = self.resize_bounds.lock() {
            *guard = None;
        }
    }

    fn configure_shadow_frame(
        &self,
        _handle: Option<NativeWindowHandle>,
        _phys_shadow_margin: i32,
        _phys_corner_radius: i32,
    ) {
        // Client-side decorations and rounded shadows are rendered directly by the UI toolkit.
    }

    fn set_topmost(&self, _handle: Option<NativeWindowHandle>, _topmost: bool) {
        // Standard Wayland xdg-shell does not allow arbitrary client-controlled always-on-top.
    }

    fn set_capture_protection(&self, _handle: Option<NativeWindowHandle>, _enabled: bool) -> bool {
        false
    }

    fn set_resize_bounds(&self, bounds: WindowResizeBounds) {
        if let Ok(mut guard) = self.resize_bounds.lock() {
            *guard = Some(bounds);
        }
    }

    fn begin_native_drag(&self) {
        // Interactive drags on Wayland must be initiated via the toolkit's xdg_toplevel::move.
    }

    fn begin_native_resize(&self, _edge: WindowResizeEdge) {
        // Interactive resizes on Wayland must be initiated via the toolkit's xdg_toplevel::resize.
    }

    fn visual_rect(&self) -> Option<PhysicalRect> {
        None
    }

    fn move_visual_to(&self, _x: i32, _y: i32) -> bool {
        false
    }

    fn apply_visual_bounds(&self, _rect: PhysicalRect, _topmost: Option<bool>) -> bool {
        false
    }

    fn resize_clamped(
        &self,
        _width: i32,
        _height: i32,
        _preferred_origin: Option<PhysicalPoint>,
        _edge_margin: i32,
    ) -> Option<PhysicalPoint> {
        None
    }

    fn begin_atomic_transition(&self, _target: PhysicalRect, _flush_before_capture: bool) -> bool {
        false
    }

    fn finish_atomic_transition(&self, _wait_vsync: bool) {}

    fn flush_paint(&self) {}
}

impl WindowFocusBackend for LinuxWaylandWindowBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        if token.0 == 0 {
            return Ok(());
        }
        tracing::debug!("Wayland forbids cross-client focus restoration");
        Err(PlatformError::Unsupported(
            "Wayland forbids cross-client focus restoration".to_owned(),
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

    fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect> {
        None
    }

    fn bring_main_to_front(&self, _keep_topmost: bool) {}

    fn register_window_role(&self, _role: WindowRole) -> Option<NativeWindowHandle> {
        None
    }

    fn reset_window_role(&self, _role: WindowRole) {}

    fn configure_tray_popup(
        &self,
        _anchor: PhysicalPoint,
        _visual_w: i32,
        _visual_h: i32,
        _shadow_margin: i32,
    ) {
    }

    fn configure_pin_sticker(&self) {}

    fn position_hover_popup(&self, _placement: HoverPopupPlacement) -> bool {
        false
    }

    fn hide_hover_popup(&self) {}

    fn activate_hover_popup(&self) {}

    fn restore_main_focus_from_hover(&self) {}

    fn is_cursor_over_role(&self, _role: WindowRole) -> Option<bool> {
        None
    }

    fn subscribe_outside_click(&self, _callback: OutsideClickCallback) -> SubscriptionGuard {
        SubscriptionGuard::noop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_window_backend_reports_explicit_boundaries_without_panicking() {
        const {
            assert!(!WAYLAND_WINDOW_CAPABILITIES.supports_global_coordinates);
            assert!(!WAYLAND_WINDOW_CAPABILITIES.supports_cross_client_focus_restore);
            assert!(!WAYLAND_WINDOW_CAPABILITIES.supports_capture_protection);
            assert!(!WAYLAND_WINDOW_CAPABILITIES.supports_external_active_window_inspection);
        }

        let backend = LinuxWaylandWindowBackend::new();
        let bounds = WindowResizeBounds {
            min_width: 320,
            min_height: 400,
            max_width: 1200,
            max_height: 900,
        };
        backend.set_resize_bounds(bounds);
        assert_eq!(backend.last_resize_bounds(), Some(bounds));
        backend.reset_main_window();
        assert_eq!(backend.last_resize_bounds(), None);

        assert!(backend.visual_rect().is_none());
        assert!(!backend.move_visual_to(100, 100));
        assert!(!backend.set_capture_protection(None, true));
        assert!(
            backend
                .restore_foreground_window(ForegroundWindowToken(0))
                .is_ok()
        );
        assert!(matches!(
            backend.restore_foreground_window(ForegroundWindowToken(42)),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(backend.capture_foreground_window().is_none());
        assert!(backend.list_running_desktop_apps().is_empty());
    }
}
