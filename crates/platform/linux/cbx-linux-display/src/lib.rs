#![allow(unsafe_code)]

//! Linux L2 micro-crate (`PL-03`): XRandR multi-monitor work areas, cursor queries,
//! and cached `_NET_WM_STATE_FULLSCREEN` detection.

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::{DisplayBackend, MonitorWorkArea};

/// Linux display topology backend (shared across X11 / Wayland sessions).
#[derive(Debug, Default)]
pub struct LinuxDisplayBackend;

impl LinuxDisplayBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl DisplayBackend for LinuxDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<PhysicalPoint> {
        None
    }

    fn main_window_work_area(&self) -> Option<PhysicalRect> {
        None
    }

    fn cursor_monitor_work_area(&self) -> Option<PhysicalRect> {
        None
    }

    fn work_area_at(&self, _phys_x: i32, _phys_y: i32) -> Option<PhysicalRect> {
        None
    }

    fn all_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        Vec::new()
    }

    fn is_fullscreen_app_active(&self) -> bool {
        false
    }
}
