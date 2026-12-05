#![allow(unsafe_code)]

//! Windows: borderless window frame, DWM rounded corners,
//! capture exclusion (`WDA_EXCLUDEFROMCAPTURE`), resize bounds, clamped movement,
//! and zero-tear DWM Cloak transitions.

mod win32_ops;

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_frame::{WindowFrameBackend, WindowResizeBounds, WindowResizeEdge};

/// Windows borderless window-frame & geometry micro-crate backend.
#[derive(Debug, Default)]
pub struct WinWindowFrameBackend {
    main_hwnd: AtomicUsize,
    shadow_margin: AtomicI32,
}

impl WinWindowFrameBackend {
    pub const fn new() -> Self {
        Self {
            main_hwnd: AtomicUsize::new(0),
            shadow_margin: AtomicI32::new(0),
        }
    }

    fn resolve_raw_hwnd(&self, explicit: Option<NativeWindowHandle>) -> Option<usize> {
        if let Some(h) = explicit {
            return Some(h.raw());
        }
        let cached = self.main_hwnd.load(Ordering::Acquire);
        (cached != 0).then_some(cached)
    }
}

impl WindowFrameBackend for WinWindowFrameBackend {
    fn remember_main_window(&self) -> Option<NativeWindowHandle> {
        let handle = win32_ops::capture_active_hwnd()?;
        self.main_hwnd.store(handle.raw(), Ordering::Release);
        Some(handle)
    }

    fn reset_main_window(&self) {
        self.main_hwnd.store(0, Ordering::Release);
    }

    fn configure_shadow_frame(
        &self,
        handle: Option<NativeWindowHandle>,
        phys_shadow_margin: i32,
        phys_corner_radius: i32,
    ) {
        self.shadow_margin
            .store(phys_shadow_margin.max(0), Ordering::Release);
        if let Some(raw) = self.resolve_raw_hwnd(handle) {
            win32_ops::configure_rounded_frame(raw, phys_shadow_margin, phys_corner_radius);
        }
    }

    fn set_topmost(&self, handle: Option<NativeWindowHandle>, topmost: bool) {
        if let Some(raw) = self.resolve_raw_hwnd(handle) {
            win32_ops::set_topmost(raw, topmost);
        }
    }

    fn set_capture_protection(&self, handle: Option<NativeWindowHandle>, enabled: bool) -> bool {
        self.resolve_raw_hwnd(handle)
            .is_some_and(|raw| win32_ops::set_capture_protection(raw, enabled))
    }

    fn set_resize_bounds(&self, bounds: WindowResizeBounds) {
        win32_ops::set_resize_bounds(bounds, self.shadow_margin.load(Ordering::Acquire));
    }

    fn begin_native_drag(&self) {
        if let Some(raw) = self.resolve_raw_hwnd(None) {
            win32_ops::begin_native_drag(raw);
        }
    }

    fn begin_native_resize(&self, edge: WindowResizeEdge) {
        if let Some(raw) = self.resolve_raw_hwnd(None) {
            win32_ops::begin_native_resize(raw, edge);
        }
    }

    fn visual_rect(&self) -> Option<PhysicalRect> {
        let raw = self.resolve_raw_hwnd(None)?;
        win32_ops::visual_rect(raw, self.shadow_margin.load(Ordering::Acquire))
    }

    fn move_visual_to(&self, x: i32, y: i32) -> bool {
        let Some(raw) = self.resolve_raw_hwnd(None) else {
            return false;
        };
        win32_ops::move_visual_to(raw, x, y, self.shadow_margin.load(Ordering::Acquire))
    }

    fn apply_visual_bounds(&self, rect: PhysicalRect, topmost: Option<bool>) -> bool {
        let Some(raw) = self.resolve_raw_hwnd(None) else {
            return false;
        };
        win32_ops::apply_visual_bounds(
            raw,
            rect,
            self.shadow_margin.load(Ordering::Acquire),
            topmost,
        )
    }

    fn resize_clamped(
        &self,
        width: i32,
        height: i32,
        preferred_origin: Option<PhysicalPoint>,
        edge_margin: i32,
    ) -> Option<PhysicalPoint> {
        let raw = self.resolve_raw_hwnd(None)?;
        win32_ops::resize_clamped(
            raw,
            width,
            height,
            preferred_origin,
            edge_margin,
            self.shadow_margin.load(Ordering::Acquire),
        )
    }

    fn begin_atomic_transition(&self, target: PhysicalRect, flush_before_capture: bool) -> bool {
        let Some(raw) = self.resolve_raw_hwnd(None) else {
            return false;
        };
        if flush_before_capture {
            win32_ops::flush_paint(raw);
        }
        let cloaked = win32_ops::set_dwm_cloak(raw, true);
        let moved = self.apply_visual_bounds(target, None);
        cloaked && moved
    }

    fn finish_atomic_transition(&self, wait_vsync: bool) {
        if let Some(raw) = self.resolve_raw_hwnd(None) {
            if wait_vsync {
                win32_ops::dwm_flush();
            }
            let _ = win32_ops::set_dwm_cloak(raw, false);
        }
    }

    fn flush_paint(&self) {
        if let Some(raw) = self.resolve_raw_hwnd(None) {
            win32_ops::flush_paint(raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_plat_window_frame::clamp_rect_to_work_area;

    use super::*;

    #[test]
    fn frame_backend_starts_unattached_and_clamps_correctly() {
        let backend = WinWindowFrameBackend::new();
        assert!(backend.visual_rect().is_none());
        let p = clamp_rect_to_work_area(
            PhysicalRect::new(2000, 1200, 342, 460),
            PhysicalRect::new(0, 0, 1920, 1040),
            8,
        );
        assert_eq!(p, PhysicalPoint { x: 1570, y: 572 });
    }
}
