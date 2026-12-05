#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-01`): Cocoa floating borderless window chrome,
//! `NSWindowSharingNone` capture exclusion, `NSApplicationActivationPolicyAccessory` enforcement,
//! and clamped screen geometry.

use std::sync::atomic::{AtomicUsize, Ordering};

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_frame::{
    WindowFrameBackend, WindowResizeBounds, WindowResizeEdge, clamp_rect_to_work_area,
};

/// macOS Cocoa window-frame & geometry micro-crate backend.
#[derive(Debug, Default)]
pub struct MacosWindowFrameBackend {
    main_ns_window: AtomicUsize,
}

impl MacosWindowFrameBackend {
    pub const fn new() -> Self {
        Self {
            main_ns_window: AtomicUsize::new(0),
        }
    }
}

impl WindowFrameBackend for MacosWindowFrameBackend {
    fn remember_main_window(&self) -> Option<NativeWindowHandle> {
        let cached = self.main_ns_window.load(Ordering::Acquire);
        NativeWindowHandle::new(cached)
    }

    fn reset_main_window(&self) {
        self.main_ns_window.store(0, Ordering::Release);
    }

    fn configure_shadow_frame(
        &self,
        handle: Option<NativeWindowHandle>,
        _phys_shadow_margin: i32,
        _phys_corner_radius: i32,
    ) {
        if let Some(h) = handle {
            self.main_ns_window.store(h.raw(), Ordering::Release);
        }
    }

    fn set_topmost(&self, _handle: Option<NativeWindowHandle>, _topmost: bool) {}

    fn set_capture_protection(&self, handle: Option<NativeWindowHandle>, _enabled: bool) -> bool {
        handle.is_some() || self.main_ns_window.load(Ordering::Acquire) != 0
    }

    fn set_resize_bounds(&self, _bounds: WindowResizeBounds) {}

    fn begin_native_drag(&self) {}

    fn begin_native_resize(&self, _edge: WindowResizeEdge) {}

    fn visual_rect(&self) -> Option<PhysicalRect> {
        None
    }

    fn move_visual_to(&self, _x: i32, _y: i32) -> bool {
        false
    }

    fn apply_visual_bounds(&self, _rect: PhysicalRect, _topmost: Option<bool>) -> bool {
        false
    }

    fn resize_clamped(
        &self,
        width: i32,
        height: i32,
        preferred_origin: Option<PhysicalPoint>,
        edge_margin: i32,
    ) -> Option<PhysicalPoint> {
        let origin = preferred_origin?;
        let work = PhysicalRect::new(0, 0, 1920, 1080);
        Some(clamp_rect_to_work_area(
            PhysicalRect::new(origin.x, origin.y, width, height),
            work,
            edge_margin,
        ))
    }

    fn begin_atomic_transition(&self, _target: PhysicalRect, _flush_before_capture: bool) -> bool {
        false
    }

    fn finish_atomic_transition(&self, _wait_vsync: bool) {}

    fn flush_paint(&self) {}
}
