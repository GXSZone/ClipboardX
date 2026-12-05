#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-02`): NSWorkspace frontmost app capture/restore,
//! AX caret lookup, non-activating NSPanel hover/tray/sticker hosts, and outside-click hooks.

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};

/// macOS AppKit/AX focus & popup host backend.
#[derive(Debug, Default)]
pub struct MacosWindowFocusBackend;

impl MacosWindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl WindowFocusBackend for MacosWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }

    fn restore_foreground_window(
        &self,
        _token: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn is_foreground_window(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_foreground_target_elevated(&self, _token: ForegroundWindowToken) -> bool {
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

    fn bring_main_to_front(&self, _keep_topmost: bool) {}

    fn register_window_role(&self, _role: WindowRole) -> Option<NativeWindowHandle> {
        None
    }

    fn reset_window_role(&self, _role: WindowRole) {}

    fn configure_tray_popup(
        &self,
        _anchor: PhysicalPoint,
        _visual_w: i32,
        _visual_h: i32,
        _shadow_margin: i32,
    ) {
    }

    fn configure_pin_sticker(&self) {}

    fn position_hover_popup(&self, _placement: HoverPopupPlacement) -> bool {
        false
    }

    fn hide_hover_popup(&self) {}

    fn activate_hover_popup(&self) {}

    fn restore_main_focus_from_hover(&self) {}

    fn is_cursor_over_role(&self, _role: WindowRole) -> Option<bool> {
        None
    }

    fn subscribe_outside_click(&self, _callback: OutsideClickCallback) -> SubscriptionGuard {
        SubscriptionGuard::noop()
    }
}
