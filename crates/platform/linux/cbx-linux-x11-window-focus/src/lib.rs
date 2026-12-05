#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

//! Linux X11: `_NET_ACTIVE_WINDOW` / `XSetInputFocus` foreground focus capture and restore,
//! active application metadata queries, and X11 auxiliary popup role tracking.

pub mod roles;
#[cfg(target_os = "linux")]
mod x11_focus;

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_model::{ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PlatformError};
    use cbx_plat_window_focus::{ActiveWindowInfo, HoverPopupPlacement, WindowRole};

    pub fn query_active_window_info() -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }
    pub fn capture_foreground_window() -> Option<ForegroundWindowToken> {
        None
    }
    pub fn restore_foreground_window(_token: ForegroundWindowToken) -> Result<(), PlatformError> {
        Ok(())
    }
    pub fn is_foreground_window(_token: ForegroundWindowToken) -> bool {
        false
    }
    pub fn is_own_process_foreground() -> bool {
        false
    }
    pub fn list_running_desktop_apps() -> Vec<String> {
        Vec::new()
    }
    pub fn bring_main_to_front(_keep_topmost: bool) {}
    pub fn register_window_role(_role: WindowRole) -> Option<NativeWindowHandle> {
        None
    }
    pub fn reset_window_role(_role: WindowRole) {}
    pub fn configure_tray_popup(_anchor: PhysicalPoint, _w: i32, _h: i32, _shadow: i32) {}
    pub fn configure_pin_sticker() {}
    pub fn position_hover_popup(_placement: HoverPopupPlacement) -> bool {
        true
    }
    pub fn hide_hover_popup() {}
    pub fn activate_hover_popup() {}
    pub fn restore_main_focus_from_hover() {}
    pub fn is_cursor_over_role(_role: WindowRole) -> Option<bool> {
        None
    }
}

#[cfg(target_os = "linux")]
use x11_focus as imp;

/// Linux X11 window-focus and auxiliary popup host backend.
#[derive(Debug, Default)]
pub struct LinuxX11WindowFocusBackend;

impl LinuxX11WindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl WindowFocusBackend for LinuxX11WindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        imp::query_active_window_info()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        imp::capture_foreground_window()
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        imp::restore_foreground_window(token)
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        imp::is_foreground_window(token)
    }

    fn is_foreground_target_elevated(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_own_process_foreground(&self) -> bool {
        imp::is_own_process_foreground()
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        imp::list_running_desktop_apps()
    }

    fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect> {
        None
    }

    fn bring_main_to_front(&self, keep_topmost: bool) {
        imp::bring_main_to_front(keep_topmost);
    }

    fn register_window_role(&self, role: WindowRole) -> Option<NativeWindowHandle> {
        imp::register_window_role(role)
    }

    fn reset_window_role(&self, role: WindowRole) {
        imp::reset_window_role(role);
    }

    fn configure_tray_popup(
        &self,
        anchor: PhysicalPoint,
        visual_w: i32,
        visual_h: i32,
        shadow_margin: i32,
    ) {
        imp::configure_tray_popup(anchor, visual_w, visual_h, shadow_margin);
    }

    fn configure_pin_sticker(&self) {
        imp::configure_pin_sticker();
    }

    fn position_hover_popup(&self, placement: HoverPopupPlacement) -> bool {
        imp::position_hover_popup(placement)
    }

    fn hide_hover_popup(&self) {
        imp::hide_hover_popup();
    }

    fn activate_hover_popup(&self) {
        imp::activate_hover_popup();
    }

    fn restore_main_focus_from_hover(&self) {
        imp::restore_main_focus_from_hover();
    }

    fn is_cursor_over_role(&self, role: WindowRole) -> Option<bool> {
        imp::is_cursor_over_role(role)
    }

    fn subscribe_outside_click(&self, _callback: OutsideClickCallback) -> SubscriptionGuard {
        SubscriptionGuard::noop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::roles::{
        X11WindowRoleRegistry, compute_hover_popup_layout, compute_transient_popup_origin,
        parse_wm_class_bytes, point_in_rect,
    };

    #[test]
    fn parses_wm_class_and_enforces_mutually_exclusive_window_roles() {
        assert_eq!(
            parse_wm_class_bytes(b"alacritty\0Alacritty\0"),
            (Some("alacritty".to_owned()), Some("Alacritty".to_owned()))
        );
        assert_eq!(parse_wm_class_bytes(b"\0\0"), (None, None));

        let reg = X11WindowRoleRegistry::new();
        reg.register(WindowRole::MainPanel, 100);
        reg.register(WindowRole::HoverPreview, 200);
        reg.register(WindowRole::TrayMenu, 300);
        assert!(reg.is_reserved_for_other_role(200, WindowRole::MainPanel));
        assert!(!reg.is_reserved_for_other_role(200, WindowRole::HoverPreview));

        // Re-registering an XID under another role moves it exclusively.
        reg.register(WindowRole::MainPanel, 200);
        assert_eq!(reg.get(WindowRole::MainPanel), 200);
        assert_eq!(reg.get(WindowRole::HoverPreview), 0);

        reg.register_with_liveness(WindowRole::PinSticker, 401, |_| true);
        reg.register_with_liveness(WindowRole::PinSticker, 402, |h| h != 401);
        assert_eq!(reg.get(WindowRole::PinSticker), 402);
    }

    #[test]
    fn hover_and_tray_popup_layouts_flip_cleanly_at_monitor_edges() {
        let work = PhysicalRect::new(0, 0, 1920, 1040);
        let placement_right_edge = HoverPopupPlacement {
            main_rect: PhysicalRect::new(1580, 100, 328, 420),
            row_top_y: 260,
            popup_width: 300,
            popup_height: 200,
            corner_radius: 12,
            shadow_margin: 8,
            gap: 8,
        };
        let (_, on_left, card) = compute_hover_popup_layout(placement_right_edge, work);
        assert!(on_left);
        assert_eq!(card.x + card.width, 1580 - 8);
        assert!(point_in_rect(card, card.x + 10, card.y + 10));

        let placement_left_edge = HoverPopupPlacement {
            main_rect: PhysicalRect::new(12, 100, 328, 420),
            ..placement_right_edge
        };
        let (_, on_left_2, card_r) = compute_hover_popup_layout(placement_left_edge, work);
        assert!(!on_left_2);
        assert_eq!(card_r.x, 12 + 328 + 8);

        let tray_pos =
            compute_transient_popup_origin(PhysicalPoint { x: 1880, y: 1030 }, 220, 180, work, 8);
        assert_eq!(tray_pos, PhysicalPoint { x: 1692, y: 842 });
    }
}
