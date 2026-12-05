#![allow(unsafe_code)]

//! Linux Wayland L2 micro-crate (`PL-01` + `PL-02`): Wayland-native graceful window frame
//! and focus adapter isolated completely from X11.

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};
use cbx_plat_window_frame::{WindowFrameBackend, WindowResizeBounds, WindowResizeEdge};

/// Linux Wayland window frame & focus backend.
#[derive(Debug, Default)]
pub struct LinuxWaylandWindowBackend;

impl LinuxWaylandWindowBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl WindowFrameBackend for LinuxWaylandWindowBackend {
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

impl WindowFocusBackend for LinuxWaylandWindowBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }
    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }
    fn restore_foreground_window(&self, _: ForegroundWindowToken) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Wayland forbids cross-client focus stealing".to_owned(),
        ))
    }
    fn is_foreground_window(&self, _: ForegroundWindowToken) -> bool {
        false
    }
    fn is_foreground_target_elevated(&self, _: ForegroundWindowToken) -> bool {
        false
    }
    fn is_own_process_foreground(&self) -> bool {
        false
    }
    fn list_running_desktop_apps(&self) -> Vec<String> {
        Vec::new()
    }
    fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect> {
        None
    }
    fn bring_main_to_front(&self, _: bool) {}
    fn register_window_role(&self, _: WindowRole) -> Option<NativeWindowHandle> {
        None
    }
    fn reset_window_role(&self, _: WindowRole) {}
    fn configure_tray_popup(&self, _: PhysicalPoint, _: i32, _: i32, _: i32) {}
    fn configure_pin_sticker(&self) {}
    fn position_hover_popup(&self, _: HoverPopupPlacement) -> bool {
        false
    }
    fn hide_hover_popup(&self) {}
    fn activate_hover_popup(&self) {}
    fn restore_main_focus_from_hover(&self) {}
    fn is_cursor_over_role(&self, _: WindowRole) -> Option<bool> {
        None
    }
    fn subscribe_outside_click(&self, _: OutsideClickCallback) -> SubscriptionGuard {
        SubscriptionGuard::noop()
    }
}
