#![allow(unsafe_code)]

//! macOS heterogeneous multi-display geometry and global pointer queries (`DisplayBackend`).
//!
//! Reads each `NSScreen`'s independent `backingScaleFactor`, `frame`, and `visibleFrame`,
//! stitching them via [`cbx_model::CocoaMultiDisplaySpace`] alongside `NSEvent::mouseLocation`
//! so mixed Retina (2x) and external (1x) monitors map without overlap or coordinate drift.

#[cfg(target_os = "macos")]
mod objc_ffi;

use cbx_model::{CocoaMultiDisplaySpace, ScreenPoint, ScreenRect, select_work_area_for_point};
use cbx_plat_display::DisplayBackend;

/// Converts a Cocoa global bottom-left mouse location (`[NSEvent mouseLocation]`) into
/// global top-left logical points relative to `primary_height_pts`.
pub fn cocoa_mouse_location_to_top_left_pts(
    primary_height_pts: f64,
    cocoa_x: f64,
    cocoa_y: f64,
) -> (f64, f64) {
    (cocoa_x, primary_height_pts - cocoa_y)
}

/// Resolves the physical monitor work area containing or nearest to `(phys_x, phys_y)` inside `space`.
pub fn resolve_work_area_in_space(
    space: &CocoaMultiDisplaySpace,
    phys_x: i32,
    phys_y: i32,
) -> Option<ScreenRect> {
    space.work_area_at_phys(phys_x, phys_y).or_else(|| {
        let areas = space.all_work_areas_phys();
        select_work_area_for_point(&areas, phys_x, phys_y)
    })
}

/// macOS AppKit / CoreGraphics backend implementing [`DisplayBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosDisplayBackend;

impl MacosDisplayBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
impl DisplayBackend for MacosDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
        let _pool = objc_ffi::AutoreleasePool::new();
        let (primary_h, space) = objc_ffi::snapshot_display_space();
        // SAFETY: `[NSEvent mouseLocation]` is a read-only class property returning global Cocoa coordinates.
        let loc = unsafe {
            objc_ffi::msg_point0(objc_ffi::cls(c"NSEvent"), objc_ffi::sel(c"mouseLocation"))
        };
        let (pt_x, pt_y) = cocoa_mouse_location_to_top_left_pts(primary_h, loc.x, loc.y);
        Some(
            space
                .point_pts_to_phys(pt_x, pt_y)
                .unwrap_or((pt_x.round() as i32, pt_y.round() as i32)),
        )
    }

    fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
        let (primary_h, space) = objc_ffi::snapshot_display_space();
        let (cx, cy) = objc_ffi::main_window_center_phys(primary_h, &space)?;
        resolve_work_area_in_space(&space, cx, cy)
    }

    fn monitor_work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        let (_, space) = objc_ffi::snapshot_display_space();
        resolve_work_area_in_space(&space, phys_x, phys_y)
    }

    fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
        objc_ffi::snapshot_display_space().1.all_work_areas_phys()
    }
}

#[cfg(not(target_os = "macos"))]
impl DisplayBackend for MacosDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
        None
    }

    fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
        None
    }

    fn monitor_work_area_at(&self, _phys_x: i32, _phys_y: i32) -> Option<ScreenRect> {
        None
    }

    fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::CocoaScreenMetrics;

    use super::*;

    #[test]
    fn cocoa_mouse_location_maps_accurately_across_heterogeneous_2x_and_1x_screens() {
        let primary_h = 900.0;
        let primary = CocoaScreenMetrics::from_cocoa_frames(
            primary_h,
            (0.0, 0.0, 1440.0, 900.0),
            (0.0, 55.0, 1440.0, 820.0),
            2.0,
        );
        let external = CocoaScreenMetrics::from_cocoa_frames(
            primary_h,
            (1440.0, 0.0, 1920.0, 1080.0),
            (1440.0, 0.0, 1920.0, 1055.0),
            1.0,
        );
        let space = CocoaMultiDisplaySpace::new(&[primary, external]);

        // Top-left corner of primary Retina screen in Cocoa coordinates is (0, 900).
        let (pt_x, pt_y) = cocoa_mouse_location_to_top_left_pts(primary_h, 100.0, 850.0);
        assert_eq!((pt_x, pt_y), (100.0, 50.0));
        assert_eq!(space.point_pts_to_phys(pt_x, pt_y), Some((200, 100)));

        // Cursor on the 1x external monitor (bottom-aligned in Cocoa: top_pts = -180 -> phys_y = -360).
        let (ext_x, ext_y) = cocoa_mouse_location_to_top_left_pts(primary_h, 1640.0, 700.0);
        assert_eq!((ext_x, ext_y), (1640.0, 200.0));
        assert_eq!(space.point_pts_to_phys(ext_x, ext_y), Some((3080, 20)));
        assert_eq!(space.point_phys_to_pts(3080, 20), Some((1640.0, 200.0)));
        assert_eq!(
            resolve_work_area_in_space(&space, 3080, 20),
            Some((2880, -335, 4800, 720))
        );
    }
}
