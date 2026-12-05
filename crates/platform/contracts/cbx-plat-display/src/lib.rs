#![forbid(unsafe_code)]

//! L1 contract micro-crate (`PL-03`): multi-monitor HiDPI topology, cursor screen queries,
//! and cached fullscreen-application detection.

use cbx_model::{PhysicalPoint, PhysicalRect};

/// Physical work area and DPI scale descriptor for a single desktop display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorWorkArea {
    pub rect: PhysicalRect,
    pub scale_factor: f32,
    pub is_primary: bool,
}

/// Computes the right-edge docked panel origin inside `work_area` for a given visual size.
pub fn compute_right_edge_origin(
    work_area: PhysicalRect,
    panel_width: i32,
    panel_height: i32,
    margin: i32,
) -> PhysicalPoint {
    let m = margin.max(0);
    let x = work_area
        .x
        .saturating_add(work_area.width)
        .saturating_sub(panel_width)
        .saturating_sub(m)
        .max(work_area.x.saturating_add(m));
    let y = work_area
        .y
        .saturating_add((work_area.height.saturating_sub(panel_height)) / 2)
        .max(work_area.y.saturating_add(m));
    PhysicalPoint { x, y }
}

/// Single-responsibility OS backend contract for display topology & fullscreen detection.
pub trait DisplayBackend: Send + Sync {
    /// Returns the current global cursor position in physical screen pixels.
    fn cursor_screen_pos(&self) -> Option<PhysicalPoint>;

    /// Returns the monitor work area currently hosting the main panel.
    fn main_window_work_area(&self) -> Option<PhysicalRect>;

    /// Returns the monitor work area hosting the current mouse cursor.
    fn cursor_monitor_work_area(&self) -> Option<PhysicalRect>;

    /// Returns the monitor work area containing or nearest to `(phys_x, phys_y)`.
    fn work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<PhysicalRect>;

    /// Enumerates all active monitor work areas across heterogeneous HiDPI displays.
    fn all_monitor_work_areas(&self) -> Vec<MonitorWorkArea>;

    /// Returns `true` when another process currently owns a fullscreen window
    /// (event-cached inside the OS micro-crate to avoid 500ms IPC polling).
    fn is_fullscreen_app_active(&self) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn right_edge_dock_centers_vertically_with_margin() {
        let area = PhysicalRect::new(0, 0, 2560, 1400);
        let origin = compute_right_edge_origin(area, 716, 460, 12);
        assert_eq!(origin, PhysicalPoint { x: 1832, y: 470 });
    }
}
