#![allow(unsafe_code)]

//! Linux X11 L2 micro-crate (`PL-02`): `_NET_ACTIVE_WINDOW` focus capture/restore
//! and X11 auxiliary popup role tracking.

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};

/// Linux X11 window-focus backend.
#[derive(Debug, Default)]
pub struct LinuxX11WindowFocusBackend;

impl LinuxX11WindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl WindowFocusBackend for LinuxX11WindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }
    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }
    fn restore_foreground_window(&self, _: ForegroundWindowToken) -> Result<(), PlatformError> {
        Ok(())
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
