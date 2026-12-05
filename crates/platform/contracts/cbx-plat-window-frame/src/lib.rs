#![forbid(unsafe_code)]

//! L1 contract micro-crate (`PL-01`): native borderless window frame, rounded shadow geometry,
//! resize bounds, atomic freeze-curtain transitions, and screen-capture exclusion.

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};

/// Interactive borderless window resize edge or corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowResizeEdge {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

/// Physical pixel resize bounds applied during user drag-resize loops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowResizeBounds {
    pub min_width: i32,
    pub min_height: i32,
    pub max_width: i32,
    pub max_height: i32,
}

/// Pure OS-independent geometry helper clamping a visual rectangle inside `work_area`
/// with a uniform `edge_margin`.
pub fn clamp_rect_to_work_area(
    desired: PhysicalRect,
    work_area: PhysicalRect,
    edge_margin: i32,
) -> PhysicalPoint {
    let margin = edge_margin.max(0);
    let min_x = work_area.x.saturating_add(margin);
    let min_y = work_area.y.saturating_add(margin);
    let max_x = work_area
        .x
        .saturating_add(work_area.width)
        .saturating_sub(desired.width)
        .saturating_sub(margin)
        .max(min_x);
    let max_y = work_area
        .y
        .saturating_add(work_area.height)
        .saturating_sub(desired.height)
        .saturating_sub(margin)
        .max(min_y);

    PhysicalPoint {
        x: desired.x.clamp(min_x, max_x),
        y: desired.y.clamp(min_y, max_y),
    }
}

/// Single-responsibility OS backend contract for borderless window chrome, geometry, and transitions.
pub trait WindowFrameBackend: Send + Sync {
    /// Captures and remembers the current active native window as the main floating panel.
    fn remember_main_window(&self) -> Option<NativeWindowHandle>;

    /// Releases any cached main-window state or subclass hooks.
    fn reset_main_window(&self);

    /// Configures transparent shadow margins and rounded-corner hit-testing.
    fn configure_shadow_frame(
        &self,
        handle: Option<NativeWindowHandle>,
        phys_shadow_margin: i32,
        phys_corner_radius: i32,
    );

    /// Updates always-on-top z-order without stealing keyboard focus.
    fn set_topmost(&self, handle: Option<NativeWindowHandle>, topmost: bool);

    /// Enables or disables OS-level screen-capture / screen-sharing exclusion.
    fn set_capture_protection(&self, handle: Option<NativeWindowHandle>, enabled: bool) -> bool;

    /// Sets interactive drag-resize bounds for the upcoming user resize loop.
    fn set_resize_bounds(&self, bounds: WindowResizeBounds);

    /// Initiates an OS-native borderless drag or resize operation.
    fn begin_native_drag(&self);
    fn begin_native_resize(&self, edge: WindowResizeEdge);

    /// Queries the current visual bounds of the main panel in physical screen pixels.
    fn visual_rect(&self) -> Option<PhysicalRect>;

    /// Moves or atomically applies exact visual bounds without stealing focus.
    fn move_visual_to(&self, x: i32, y: i32) -> bool;
    fn apply_visual_bounds(&self, rect: PhysicalRect, topmost: Option<bool>) -> bool;

    /// Clamps and resizes the main panel inside its hosting monitor work area.
    fn resize_clamped(
        &self,
        width: i32,
        height: i32,
        preferred_origin: Option<PhysicalPoint>,
        edge_margin: i32,
    ) -> Option<PhysicalPoint>;

    /// Begins / finishes a zero-tear atomic transition (e.g. Windows DWM cloak + curtain).
    fn begin_atomic_transition(&self, target: PhysicalRect, flush_before_capture: bool) -> bool;
    fn finish_atomic_transition(&self, wait_vsync: bool);

    /// Forces an immediate synchronous paint when supported by the OS.
    fn flush_paint(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_rect_keeps_window_inside_work_area_with_margin() {
        let work = PhysicalRect::new(0, 0, 1920, 1040);
        let desired = PhysicalRect::new(1800, 900, 342, 460);
        let clamped = clamp_rect_to_work_area(desired, work, 12);
        assert_eq!(clamped, PhysicalPoint { x: 1566, y: 568 });
    }
}
