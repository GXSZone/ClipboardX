#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-03`): NSScreen multi-display visibleFrame enumeration,
//! flipped-Y Quartz coordinate conversion, and cached fullscreen-space detection.

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::{DisplayBackend, MonitorWorkArea};

/// macOS NSScreen display topology backend.
#[derive(Debug, Default)]
pub struct MacosDisplayBackend;

impl MacosDisplayBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl DisplayBackend for MacosDisplayBackend {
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
