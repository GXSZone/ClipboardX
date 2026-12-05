#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

//! Linux X11: EWMH borderless frame, `_NET_WM_STATE_ABOVE`,
//! `_NET_WM_STATE_SKIP_TASKBAR` / `_NET_WM_STATE_SKIP_PAGER`, `_NET_WM_MOVERESIZE`,
//! `WM_NORMAL_HINTS` resize bounds, and work-area-clamped geometry isolated from Wayland.

#[cfg(target_os = "linux")]
mod x11_frame;

use std::sync::atomic::{AtomicUsize, Ordering};

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_frame::{WindowFrameBackend, WindowResizeBounds, WindowResizeEdge};

/// Maps [`WindowResizeEdge`] to EWMH `_NET_WM_MOVERESIZE_*` direction constants.
pub const fn x11_moveresize_direction(edge: WindowResizeEdge) -> i64 {
    match edge {
        WindowResizeEdge::NorthWest => 0,
        WindowResizeEdge::North => 1,
        WindowResizeEdge::NorthEast => 2,
        WindowResizeEdge::East => 3,
        WindowResizeEdge::SouthEast => 4,
        WindowResizeEdge::South => 5,
        WindowResizeEdge::SouthWest => 6,
        WindowResizeEdge::West => 7,
    }
}

/// Parses EWMH `_NET_WORKAREA` 4-tuples `(x, y, width, height)` into [`PhysicalRect`] values.
pub fn parse_net_workarea_quads(values: &[u64]) -> Vec<PhysicalRect> {
    values
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|&[raw_x, raw_y, raw_w, raw_h]| {
            let x = i32::try_from(raw_x).ok()?;
            let y = i32::try_from(raw_y).ok()?;
            let width = i32::try_from(raw_w).ok()?;
            let height = i32::try_from(raw_h).ok()?;
            (width > 0 && height > 0).then_some(PhysicalRect::new(x, y, width, height))
        })
        .collect()
}

/// Intersects a monitor rectangle with a global `_NET_WORKAREA` rectangle.
pub fn intersect_monitor_with_workarea(
    monitor: PhysicalRect,
    workarea: PhysicalRect,
) -> PhysicalRect {
    let left = monitor.x.max(workarea.x);
    let top = monitor.y.max(workarea.y);
    let right = monitor
        .x
        .saturating_add(monitor.width)
        .min(workarea.x.saturating_add(workarea.width));
    let bottom = monitor
        .y
        .saturating_add(monitor.height)
        .min(workarea.y.saturating_add(workarea.height));
    if right > left && bottom > top {
        PhysicalRect::new(left, top, right - left, bottom - top)
    } else {
        monitor
    }
}

/// Selects the work area containing `point`, or the nearest work area by clamped Manhattan distance.
pub fn select_work_area_for_point(
    areas: &[PhysicalRect],
    point: PhysicalPoint,
) -> Option<PhysicalRect> {
    if let Some(&hit) = areas.iter().find(|r| {
        point.x >= r.x
            && point.x < r.x.saturating_add(r.width)
            && point.y >= r.y
            && point.y < r.y.saturating_add(r.height)
    }) {
        return Some(hit);
    }
    areas.iter().copied().min_by_key(|r| {
        let cx = point.x.clamp(r.x, r.x.saturating_add(r.width).max(r.x));
        let cy = point.y.clamp(r.y, r.y.saturating_add(r.height).max(r.y));
        i64::from((point.x - cx).abs()) + i64::from((point.y - cy).abs())
    })
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
    use cbx_plat_window_frame::{WindowResizeBounds, WindowResizeEdge};

    pub fn remember_main_window() -> Option<NativeWindowHandle> {
        None
    }
    pub fn configure_shadow_frame(_raw: usize) {}
    pub fn set_topmost(_raw: usize, _topmost: bool) {}
    pub fn set_resize_bounds(_raw: usize, _bounds: WindowResizeBounds) {}
    pub fn begin_native_drag(_raw: usize) {}
    pub fn begin_native_resize(_raw: usize, _edge: WindowResizeEdge) {}
    pub fn visual_rect(_raw: usize) -> Option<PhysicalRect> {
        None
    }
    pub fn move_visual_to(_raw: usize, _x: i32, _y: i32) -> bool {
        false
    }
    pub fn apply_visual_bounds(_raw: usize, _rect: PhysicalRect, _topmost: Option<bool>) -> bool {
        false
    }
    pub fn resize_clamped(
        _raw: usize,
        _width: i32,
        _height: i32,
        _preferred_origin: Option<PhysicalPoint>,
        _edge_margin: i32,
    ) -> Option<PhysicalPoint> {
        None
    }
    pub fn flush_paint() {}
}

#[cfg(target_os = "linux")]
use x11_frame as imp;

/// Linux X11 window-frame backend.
#[derive(Debug, Default)]
pub struct LinuxX11WindowFrameBackend {
    main_xid: AtomicUsize,
}

impl LinuxX11WindowFrameBackend {
    pub const fn new() -> Self {
        Self {
            main_xid: AtomicUsize::new(0),
        }
    }

    fn resolve_raw(&self, explicit: Option<NativeWindowHandle>) -> usize {
        explicit
            .map(NativeWindowHandle::raw)
            .unwrap_or_else(|| self.main_xid.load(Ordering::Acquire))
    }
}

impl WindowFrameBackend for LinuxX11WindowFrameBackend {
    fn remember_main_window(&self) -> Option<NativeWindowHandle> {
        let handle = imp::remember_main_window()?;
        self.main_xid.store(handle.raw(), Ordering::Release);
        Some(handle)
    }

    fn reset_main_window(&self) {
        self.main_xid.store(0, Ordering::Release);
    }

    fn configure_shadow_frame(
        &self,
        handle: Option<NativeWindowHandle>,
        _phys_shadow_margin: i32,
        _phys_corner_radius: i32,
    ) {
        imp::configure_shadow_frame(self.resolve_raw(handle));
    }

    fn set_topmost(&self, handle: Option<NativeWindowHandle>, topmost: bool) {
        imp::set_topmost(self.resolve_raw(handle), topmost);
    }

    fn set_capture_protection(&self, _handle: Option<NativeWindowHandle>, _enabled: bool) -> bool {
        false
    }

    fn set_resize_bounds(&self, bounds: WindowResizeBounds) {
        imp::set_resize_bounds(self.resolve_raw(None), bounds);
    }

    fn begin_native_drag(&self) {
        imp::begin_native_drag(self.resolve_raw(None));
    }

    fn begin_native_resize(&self, edge: WindowResizeEdge) {
        imp::begin_native_resize(self.resolve_raw(None), edge);
    }

    fn visual_rect(&self) -> Option<PhysicalRect> {
        imp::visual_rect(self.resolve_raw(None))
    }

    fn move_visual_to(&self, x: i32, y: i32) -> bool {
        imp::move_visual_to(self.resolve_raw(None), x, y)
    }

    fn apply_visual_bounds(&self, rect: PhysicalRect, topmost: Option<bool>) -> bool {
        imp::apply_visual_bounds(self.resolve_raw(None), rect, topmost)
    }

    fn resize_clamped(
        &self,
        width: i32,
        height: i32,
        preferred_origin: Option<PhysicalPoint>,
        edge_margin: i32,
    ) -> Option<PhysicalPoint> {
        imp::resize_clamped(
            self.resolve_raw(None),
            width,
            height,
            preferred_origin,
            edge_margin,
        )
    }

    fn begin_atomic_transition(&self, _target: PhysicalRect, _flush_before_capture: bool) -> bool {
        false
    }

    fn finish_atomic_transition(&self, _wait_vsync: bool) {}

    fn flush_paint(&self) {
        imp::flush_paint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_eight_ewmh_moveresize_directions_and_workareas() {
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::NorthWest), 0);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::North), 1);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::NorthEast), 2);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::East), 3);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::SouthEast), 4);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::South), 5);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::SouthWest), 6);
        assert_eq!(x11_moveresize_direction(WindowResizeEdge::West), 7);

        let quads = parse_net_workarea_quads(&[0, 28, 1920, 1052]);
        assert_eq!(quads, vec![PhysicalRect::new(0, 28, 1920, 1052)]);
        assert_eq!(
            intersect_monitor_with_workarea(PhysicalRect::new(0, 0, 1920, 1080), quads[0]),
            PhysicalRect::new(0, 28, 1920, 1052)
        );
        assert_eq!(
            select_work_area_for_point(&quads, PhysicalPoint { x: 100, y: 100 }),
            Some(quads[0])
        );
    }

    #[test]
    fn x11_frame_backend_degrades_capture_protection_and_atomic_transition_safely() {
        let backend = LinuxX11WindowFrameBackend::new();
        assert!(!backend.set_capture_protection(None, true));
        assert!(!backend.begin_atomic_transition(PhysicalRect::new(0, 0, 400, 500), false));
        backend.reset_main_window();
    }
}
