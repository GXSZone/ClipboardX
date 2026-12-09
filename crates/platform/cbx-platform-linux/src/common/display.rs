//! Linux X11 / XRandR [`DisplayBackend`] implementation with graceful pure-Wayland fallback.
//!
//! Combines `libXrandr` CRTC and monitor enumeration (`XRRGetScreenResourcesCurrent` /
//! `XRRGetCrtcInfo` and `XRRGetMonitors`) with EWMH `_NET_WORKAREA` intersections, queries
//! global root pointer coordinates via `XQueryPointer`, and samples clipped root-window pixel
//! grids via `XGetImage` when an X11 connection is available.

use cbx_model::{ScreenPixelGrid, ScreenPoint, ScreenRect};
use cbx_platform_shared::DisplayBackend;

pub use crate::ffi::resolve_linux_monitor_work_areas;

/// Isolated Linux display geometry and pointer coordinate backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxDisplayBackend;

impl LinuxDisplayBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use cbx_model::{ScreenPixelGrid, ScreenPoint, ScreenRect, select_work_area_for_point};

    use crate::ffi::x11::{
        sample_x11_root_pixel_grid, supports_x11_screen_color_picker, with_own_x11_window, with_x11,
    };

    pub(super) fn cursor_screen_pos() -> Option<ScreenPoint> {
        with_x11(|conn| conn.query_pointer_root()).flatten()
    }

    pub(super) fn all_monitor_work_areas() -> Vec<ScreenRect> {
        with_x11(|conn| conn.query_all_monitor_work_areas()).unwrap_or_default()
    }

    pub(super) fn monitor_work_area_at(phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        let areas = all_monitor_work_areas();
        select_work_area_for_point(&areas, phys_x, phys_y)
    }

    pub(super) fn main_window_monitor_work_area() -> Option<ScreenRect> {
        with_own_x11_window(|conn| {
            let win = conn.resolve_main_window()?;
            let (l, t, r, b) = conn.window_rect(win)?;
            let areas = conn.query_all_monitor_work_areas();
            select_work_area_for_point(&areas, l + (r - l) / 2, t + (b - t) / 2)
        })
        .flatten()
    }

    pub(super) fn supports_screen_color_picker() -> bool {
        supports_x11_screen_color_picker()
    }

    pub(super) fn sample_screen_pixel_grid(
        center_x: i32,
        center_y: i32,
        radius: u32,
    ) -> Option<ScreenPixelGrid> {
        sample_x11_root_pixel_grid(center_x, center_y, radius)
    }
}

impl DisplayBackend for LinuxDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
        #[cfg(target_os = "linux")]
        {
            imp::cursor_screen_pos()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
        #[cfg(target_os = "linux")]
        {
            imp::main_window_monitor_work_area()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn monitor_work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        #[cfg(target_os = "linux")]
        {
            imp::monitor_work_area_at(phys_x, phys_y)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (phys_x, phys_y);
            None
        }
    }

    fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
        #[cfg(target_os = "linux")]
        {
            imp::all_monitor_work_areas()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    fn supports_screen_color_picker(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::supports_screen_color_picker()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn sample_screen_pixel_grid(
        &self,
        center_x: i32,
        center_y: i32,
        radius: u32,
    ) -> Option<ScreenPixelGrid> {
        #[cfg(target_os = "linux")]
        {
            imp::sample_screen_pixel_grid(center_x, center_y, radius)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (center_x, center_y, radius);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::select_work_area_for_point;

    use super::*;

    #[test]
    fn resolves_multi_monitor_work_areas_with_ewmh_panel_insets_and_fallbacks() {
        let monitors = [(0, 0, 1920, 1080), (1920, 0, 3840, 1080)];
        let net_workarea = [0, 32, 3840, 1048];
        let areas = resolve_linux_monitor_work_areas(Some(&monitors), &net_workarea, None);
        assert_eq!(areas, vec![(0, 32, 1920, 1080), (1920, 32, 3840, 1080)]);
        assert_eq!(
            select_work_area_for_point(&areas, 2500, 400),
            Some((1920, 32, 3840, 1080))
        );

        let fallback_wa = resolve_linux_monitor_work_areas(None, &[0, 28, 2560, 1412], None);
        assert_eq!(fallback_wa, vec![(0, 28, 2560, 1440)]);

        let fallback_screen = resolve_linux_monitor_work_areas(None, &[], Some((1920, 1080)));
        assert_eq!(fallback_screen, vec![(0, 0, 1920, 1080)]);

        let pure_wayland_empty = resolve_linux_monitor_work_areas(None, &[], None);
        assert!(pure_wayland_empty.is_empty());
    }

    #[test]
    fn x11_own_window_bridge_matches_gpui_wayland_backend_selection() {
        use cbx_platform_shared::should_use_x11_own_window_bridge;

        assert!(!should_use_x11_own_window_bridge(Some("wayland-0")));
        assert!(!should_use_x11_own_window_bridge(Some("wayland-1")));
        assert!(should_use_x11_own_window_bridge(None));
        assert!(should_use_x11_own_window_bridge(Some("")));
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn non_linux_host_degrades_cleanly_without_panicking() {
        use cbx_model::DEFAULT_COLOR_PICKER_GRID_RADIUS;

        let backend = LinuxDisplayBackend::new();
        assert_eq!(backend.cursor_screen_pos(), None);
        assert_eq!(backend.cursor_screen_y(), None);
        assert_eq!(backend.main_window_monitor_work_area(), None);
        assert_eq!(backend.cursor_monitor_work_area(), None);
        assert_eq!(backend.monitor_work_area_at(100, 200), None);
        assert!(backend.all_monitor_work_areas().is_empty());
        assert!(!backend.supports_screen_color_picker());
        assert_eq!(
            backend.sample_screen_pixel_grid(0, 0, DEFAULT_COLOR_PICKER_GRID_RADIUS),
            None
        );
        assert_eq!(
            backend.sample_cursor_pixel_grid(DEFAULT_COLOR_PICKER_GRID_RADIUS),
            None
        );
    }
}
