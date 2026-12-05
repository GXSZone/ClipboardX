#![allow(unsafe_code)]

//! macOS `NSScreen` multi-display visibleFrame enumeration, Retina `backingScaleFactor`
//! heterogeneous stitching, cursor-monitor lookup, and cached fullscreen-app detection.

mod space;

#[cfg(target_os = "macos")]
mod cocoa;

use std::sync::Mutex;
use std::time::Instant;

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::{DisplayBackend, MonitorWorkArea};

pub use space::{
    CocoaMultiDisplaySpace, CocoaScreenMetrics, cocoa_rect_to_top_left, rect_covers_display,
    sanitize_backing_scale,
};

/// macOS `NSScreen` display topology and fullscreen-detection backend.
#[derive(Debug, Default)]
pub struct MacosDisplayBackend {
    fullscreen_cache: Mutex<Option<(Instant, bool)>>,
}

impl MacosDisplayBackend {
    pub const fn new() -> Self {
        Self {
            fullscreen_cache: Mutex::new(None),
        }
    }
}

impl DisplayBackend for MacosDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<PhysicalPoint> {
        #[cfg(target_os = "macos")]
        {
            cocoa::cursor_screen_pos()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn main_window_work_area(&self) -> Option<PhysicalRect> {
        #[cfg(target_os = "macos")]
        {
            cocoa::main_window_work_area()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn cursor_monitor_work_area(&self) -> Option<PhysicalRect> {
        #[cfg(target_os = "macos")]
        {
            cocoa::cursor_monitor_work_area()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
        #[cfg(target_os = "macos")]
        {
            cocoa::work_area_at(phys_x, phys_y)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (phys_x, phys_y);
            None
        }
    }

    fn all_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        #[cfg(target_os = "macos")]
        {
            cocoa::all_monitor_work_areas()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
    }

    fn is_fullscreen_app_active(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            cocoa::is_fullscreen_app_active(&self.fullscreen_cache)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = &self.fullscreen_cache;
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_backend_constructs_cleanly() {
        let backend = MacosDisplayBackend::new();
        let _ = backend.all_monitor_work_areas();
    }
}
