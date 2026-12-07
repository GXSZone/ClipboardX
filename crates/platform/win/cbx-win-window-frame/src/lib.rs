#![allow(unsafe_code)]

//! Windows Win32 and DWM window framing backend for the main floating panel, pin-sticker windows,
//! rounded-corner hit-test pass-through, capture exclusion, and zero-tear atomic transitions.

use cbx_model::{ScreenPoint, ScreenRect, WindowResizeEdge};
use cbx_plat_window_frame::WindowFrameBackend;

#[cfg(target_os = "windows")]
mod frame;
#[cfg(target_os = "windows")]
mod transition;

/// Windows native implementation of [`WindowFrameBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinWindowFrameBackend;

impl WinWindowFrameBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
impl WindowFrameBackend for WinWindowFrameBackend {
    fn remember_main_window(&self) {
        frame::remember_main_window();
    }

    fn reset_main_window(&self) {
        frame::reset_main_window();
    }

    fn set_main_window_topmost(&self, topmost: bool) {
        frame::set_main_window_topmost(topmost);
    }

    fn set_main_window_visible(&self, visible: bool) -> bool {
        frame::set_main_window_visible(visible)
    }

    fn set_main_window_capture_protection(&self, enabled: bool) -> bool {
        frame::set_main_window_capture_protection(enabled)
    }

    fn bring_main_window_to_front(&self, keep_topmost: bool) {
        frame::bring_main_window_to_front(keep_topmost);
    }

    fn configure_custom_shadow_window(&self, phys_shadow_margin: i32, phys_corner_radius: i32) {
        frame::configure_custom_shadow_window(phys_shadow_margin, phys_corner_radius);
    }

    fn configure_pin_sticker_window(&self) {
        frame::configure_pin_sticker_window();
    }

    fn begin_native_window_drag(&self) {
        frame::begin_native_window_drag();
    }

    fn begin_native_window_resize(&self, edge: WindowResizeEdge) {
        frame::begin_native_window_resize(edge);
    }

    fn main_window_visual_rect(&self) -> Option<ScreenRect> {
        frame::main_window_visual_rect()
    }

    fn main_window_visual_origin(&self) -> Option<ScreenPoint> {
        frame::main_window_visual_origin()
    }

    fn move_main_window_visual_to(&self, phys_visual_x: i32, phys_visual_y: i32) -> bool {
        frame::move_main_window_visual_to(phys_visual_x, phys_visual_y)
    }

    fn apply_main_window_visual_bounds(
        &self,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        topmost: Option<bool>,
    ) -> bool {
        frame::apply_main_window_visual_bounds(
            phys_vis_x, phys_vis_y, phys_vis_w, phys_vis_h, topmost,
        )
    }

    fn predict_clamped_visual_origin(
        &self,
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        frame::predict_clamped_visual_origin(
            phys_visual_width,
            phys_visual_height,
            preferred_visual_origin,
            phys_edge_margin,
        )
    }

    fn resize_main_window_clamped(
        &self,
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        frame::resize_main_window_clamped(
            phys_visual_width,
            phys_visual_height,
            preferred_visual_origin,
            phys_edge_margin,
        )
    }

    fn flush_main_window_paint(&self) {
        frame::flush_main_window_paint();
    }

    fn begin_atomic_window_transition(
        &self,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        flush_before_capture: bool,
    ) -> bool {
        transition::begin_atomic_window_transition(
            phys_vis_x,
            phys_vis_y,
            phys_vis_w,
            phys_vis_h,
            flush_before_capture,
        )
    }

    fn finish_atomic_window_transition(&self, wait_vsync: bool) {
        transition::finish_atomic_window_transition(wait_vsync);
    }
}

#[cfg(not(target_os = "windows"))]
impl WindowFrameBackend for WinWindowFrameBackend {
    fn remember_main_window(&self) {}

    fn reset_main_window(&self) {}

    fn set_main_window_topmost(&self, _topmost: bool) {}

    fn set_main_window_visible(&self, _visible: bool) -> bool {
        false
    }

    fn set_main_window_capture_protection(&self, _enabled: bool) -> bool {
        false
    }

    fn bring_main_window_to_front(&self, _keep_topmost: bool) {}

    fn configure_custom_shadow_window(&self, _phys_shadow_margin: i32, _phys_corner_radius: i32) {}

    fn configure_pin_sticker_window(&self) {}

    fn begin_native_window_drag(&self) {}

    fn begin_native_window_resize(&self, _edge: WindowResizeEdge) {}

    fn main_window_visual_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn move_main_window_visual_to(&self, _phys_visual_x: i32, _phys_visual_y: i32) -> bool {
        false
    }

    fn apply_main_window_visual_bounds(
        &self,
        _phys_vis_x: i32,
        _phys_vis_y: i32,
        _phys_vis_w: i32,
        _phys_vis_h: i32,
        _topmost: Option<bool>,
    ) -> bool {
        false
    }

    fn predict_clamped_visual_origin(
        &self,
        _phys_visual_width: i32,
        _phys_visual_height: i32,
        _preferred_visual_origin: Option<ScreenPoint>,
        _phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        None
    }

    fn resize_main_window_clamped(
        &self,
        _phys_visual_width: i32,
        _phys_visual_height: i32,
        _preferred_visual_origin: Option<ScreenPoint>,
        _phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        None
    }

    fn flush_main_window_paint(&self) {}

    fn begin_atomic_window_transition(
        &self,
        _phys_vis_x: i32,
        _phys_vis_y: i32,
        _phys_vis_w: i32,
        _phys_vis_h: i32,
        _flush_before_capture: bool,
    ) -> bool {
        false
    }

    fn finish_atomic_window_transition(&self, _wait_vsync: bool) {}
}
