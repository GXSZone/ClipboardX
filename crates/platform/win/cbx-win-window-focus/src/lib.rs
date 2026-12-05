#![allow(unsafe_code)]

//! Windows L2 micro-crate (`PL-02`): external foreground capture/restore/UAC elevation probe,
//! text caret screen rect, HoverPreview/TrayMenu/PinSticker host control, and cursor hit-tests.

mod foreground;
mod popups;

use std::sync::atomic::{AtomicUsize, Ordering};

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};

/// Windows focus arbitration & auxiliary window host micro-crate backend.
#[derive(Debug, Default)]
pub struct WinWindowFocusBackend {
    main_hwnd: AtomicUsize,
    hover_hwnd: AtomicUsize,
    tray_hwnd: AtomicUsize,
}

impl WinWindowFocusBackend {
    pub const fn new() -> Self {
        Self {
            main_hwnd: AtomicUsize::new(0),
            hover_hwnd: AtomicUsize::new(0),
            tray_hwnd: AtomicUsize::new(0),
        }
    }

    fn slot(&self, role: WindowRole) -> Option<&AtomicUsize> {
        match role {
            WindowRole::MainPanel => Some(&self.main_hwnd),
            WindowRole::HoverPreview => Some(&self.hover_hwnd),
            WindowRole::TrayMenu => Some(&self.tray_hwnd),
            WindowRole::PinSticker => None,
        }
    }
}

impl WindowFocusBackend for WinWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        foreground::query_active_window_info()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        foreground::capture_foreground()
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        foreground::restore_foreground(token)
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_foreground(token)
    }

    fn is_foreground_target_elevated(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_target_elevated(token)
    }

    fn is_own_process_foreground(&self) -> bool {
        foreground::is_own_process_foreground()
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        foreground::list_running_apps()
    }

    fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect> {
        foreground::foreground_caret_rect()
    }

    fn bring_main_to_front(&self, keep_topmost: bool) {
        foreground::bring_to_front(self.main_hwnd.load(Ordering::Acquire), keep_topmost);
    }

    fn register_window_role(&self, role: WindowRole) -> Option<NativeWindowHandle> {
        let handle = foreground::active_handle()?;
        if let Some(slot) = self.slot(role) {
            slot.store(handle.raw(), Ordering::Release);
        }
        Some(handle)
    }

    fn reset_window_role(&self, role: WindowRole) {
        if let Some(slot) = self.slot(role) {
            slot.store(0, Ordering::Release);
        }
    }

    fn configure_tray_popup(
        &self,
        anchor: PhysicalPoint,
        visual_w: i32,
        visual_h: i32,
        shadow_margin: i32,
    ) {
        popups::configure_tray_popup(
            self.tray_hwnd.load(Ordering::Acquire),
            anchor,
            visual_w,
            visual_h,
            shadow_margin,
        );
    }

    fn configure_pin_sticker(&self) {
        if let Some(h) = foreground::active_handle() {
            popups::configure_topmost_noactivate(h.raw());
        }
    }

    fn position_hover_popup(&self, placement: HoverPopupPlacement) -> bool {
        popups::position_hover_popup(self.hover_hwnd.load(Ordering::Acquire), placement)
    }

    fn hide_hover_popup(&self) {
        popups::hide_window(self.hover_hwnd.load(Ordering::Acquire));
    }

    fn activate_hover_popup(&self) {
        popups::activate_window(self.hover_hwnd.load(Ordering::Acquire));
    }

    fn restore_main_focus_from_hover(&self) {
        popups::activate_window(self.main_hwnd.load(Ordering::Acquire));
    }

    fn is_cursor_over_role(&self, role: WindowRole) -> Option<bool> {
        let raw = self.slot(role)?.load(Ordering::Acquire);
        popups::is_cursor_over_hwnd(raw)
    }

    fn subscribe_outside_click(&self, _callback: OutsideClickCallback) -> SubscriptionGuard {
        SubscriptionGuard::noop()
    }
}
