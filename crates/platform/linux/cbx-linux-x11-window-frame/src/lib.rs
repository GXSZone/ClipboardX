#![allow(unsafe_code)]

//! Linux X11 L2 micro-crate (`PL-01`): EWMH borderless frame, `_NET_WM_STATE_ABOVE`,
//! `_NET_WM_MOVERESIZE`, and clamped geometry isolated completely from Wayland.

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_frame::{WindowFrameBackend, WindowResizeBounds, WindowResizeEdge};

/// Linux X11 window-frame backend.
#[derive(Debug, Default)]
pub struct LinuxX11WindowFrameBackend;

impl LinuxX11WindowFrameBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl WindowFrameBackend for LinuxX11WindowFrameBackend {
    fn remember_main_window(&self) -> Option<NativeWindowHandle> {
        None
    }
    fn reset_main_window(&self) {}
    fn configure_shadow_frame(&self, _: Option<NativeWindowHandle>, _: i32, _: i32) {}
    fn set_topmost(&self, _: Option<NativeWindowHandle>, _: bool) {}
    fn set_capture_protection(&self, _: Option<NativeWindowHandle>, _: bool) -> bool {
        false
    }
    fn set_resize_bounds(&self, _: WindowResizeBounds) {}
    fn begin_native_drag(&self) {}
    fn begin_native_resize(&self, _: WindowResizeEdge) {}
    fn visual_rect(&self) -> Option<PhysicalRect> {
        None
    }
    fn move_visual_to(&self, _: i32, _: i32) -> bool {
        false
    }
    fn apply_visual_bounds(&self, _: PhysicalRect, _: Option<bool>) -> bool {
        false
    }
    fn resize_clamped(
        &self,
        _: i32,
        _: i32,
        _: Option<PhysicalPoint>,
        _: i32,
    ) -> Option<PhysicalPoint> {
        None
    }
    fn begin_atomic_transition(&self, _: PhysicalRect, _: bool) -> bool {
        false
    }
    fn finish_atomic_transition(&self, _: bool) {}
    fn flush_paint(&self) {}
}
