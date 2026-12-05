#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

//! Linux: XRandR multi-monitor work areas (`_NET_WORKAREA` intersection), cursor queries,
//! cached `_NET_WM_STATE_FULLSCREEN` detection, and safe Wayland primary-screen fallback.

pub mod geometry;
#[cfg(target_os = "linux")]
mod xrandr;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::{DisplayBackend, MonitorWorkArea};

const FULLSCREEN_CACHE_TTL_MS: u64 = 120;

/// Linux display topology backend (shared across X11 and Wayland sessions).
#[derive(Debug, Default)]
pub struct LinuxDisplayBackend {
    last_fs_probe_ms: AtomicU64,
    last_fs_value: AtomicBool,
}

impl LinuxDisplayBackend {
    pub const fn new() -> Self {
        Self {
            last_fs_probe_ms: AtomicU64::new(0),
            last_fs_value: AtomicBool::new(false),
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_model::{PhysicalPoint, PhysicalRect};
    use cbx_plat_display::MonitorWorkArea;

    pub fn cursor_screen_pos() -> Option<PhysicalPoint> {
        None
    }
    pub fn main_window_work_area() -> Option<PhysicalRect> {
        None
    }
    pub fn cursor_monitor_work_area() -> Option<PhysicalRect> {
        None
    }
    pub fn work_area_at(_x: i32, _y: i32) -> Option<PhysicalRect> {
        None
    }
    pub fn all_monitor_work_areas() -> Vec<MonitorWorkArea> {
        Vec::new()
    }
    pub fn probe_fullscreen() -> bool {
        false
    }
}

#[cfg(target_os = "linux")]
use xrandr as imp;

impl DisplayBackend for LinuxDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<PhysicalPoint> {
        imp::cursor_screen_pos()
    }

    fn main_window_work_area(&self) -> Option<PhysicalRect> {
        imp::main_window_work_area()
    }

    fn cursor_monitor_work_area(&self) -> Option<PhysicalRect> {
        imp::cursor_monitor_work_area()
    }

    fn work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
        imp::work_area_at(phys_x, phys_y)
    }

    fn all_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        imp::all_monitor_work_areas()
    }

    fn is_fullscreen_app_active(&self) -> bool {
        let now = now_epoch_ms();
        let last = self.last_fs_probe_ms.load(Ordering::Relaxed);
        if last != 0 && now.saturating_sub(last) < FULLSCREEN_CACHE_TTL_MS {
            return self.last_fs_value.load(Ordering::Relaxed);
        }
        let val = imp::probe_fullscreen();
        self.last_fs_value.store(val, Ordering::Relaxed);
        self.last_fs_probe_ms.store(now, Ordering::Relaxed);
        val
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{
        WAYLAND_FALLBACK_WORK_AREA, intersect_monitor_with_workarea, parse_net_workarea_quads,
        point_in_rect, rect_covers_display, select_work_area_for_point, wayland_fallback_monitors,
    };

    #[test]
    fn parses_net_workarea_quads_and_intersects_multi_monitor_bounds() {
        let parsed = parse_net_workarea_quads(&[0, 32, 1920, 1048, 0, 0, 0, 0, 99]);
        assert_eq!(parsed, vec![PhysicalRect::new(0, 32, 1920, 1048)]);

        let primary = PhysicalRect::new(0, 0, 1920, 1080);
        let secondary = PhysicalRect::new(1920, 0, 1920, 1080);
        assert_eq!(
            intersect_monitor_with_workarea(primary, parsed[0]),
            PhysicalRect::new(0, 32, 1920, 1048)
        );
        // Non-overlapping secondary monitor retains full bounds.
        assert_eq!(
            intersect_monitor_with_workarea(secondary, parsed[0]),
            secondary
        );
    }

    #[test]
    fn selects_containing_or_nearest_monitor_and_detects_fullscreen_coverage() {
        let areas = vec![
            MonitorWorkArea {
                rect: PhysicalRect::new(0, 32, 1920, 1048),
                scale_factor: 1.0,
                is_primary: true,
            },
            MonitorWorkArea {
                rect: PhysicalRect::new(1920, 0, 2560, 1440),
                scale_factor: 1.0,
                is_primary: false,
            },
        ];
        assert_eq!(
            select_work_area_for_point(&areas, PhysicalPoint { x: 2400, y: 400 }),
            Some(areas[1].rect)
        );
        assert_eq!(
            select_work_area_for_point(&areas, PhysicalPoint { x: -50, y: 200 }),
            Some(areas[0].rect)
        );
        assert!(point_in_rect(areas[0].rect, 100, 100));
        assert!(!point_in_rect(areas[0].rect, 100, 10));

        let display = PhysicalRect::new(0, 0, 1920, 1080);
        assert!(rect_covers_display(
            PhysicalRect::new(1, 1, 1918, 1078),
            display,
            2
        ));
        assert!(!rect_covers_display(
            PhysicalRect::new(100, 100, 800, 600),
            display,
            2
        ));
    }

    #[test]
    fn wayland_fallback_returns_valid_primary_monitor() {
        let monitors = wayland_fallback_monitors();
        assert_eq!(monitors.len(), 1);
        assert_eq!(monitors[0].rect, WAYLAND_FALLBACK_WORK_AREA);
        assert!(monitors[0].is_primary);
    }
}
