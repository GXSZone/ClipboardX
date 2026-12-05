#![allow(unsafe_code)]

//! macOS `NSWorkspace` frontmost application capture and restoration (PID + bundle identifier),
//! Accessibility (`AXUIElement`) window title and caret queries, auxiliary popup hosts
//! (`HoverPreview`, `TrayMenu`, `PinSticker`), and event-driven focus-resignation callbacks.

mod layout;

#[cfg(target_os = "macos")]
mod focus_ax;
#[cfg(target_os = "macos")]
mod objc;
#[cfg(target_os = "macos")]
mod popups;

use std::collections::HashMap;
use std::sync::Mutex;

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{
    ActiveWindowInfo, HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard,
    WindowFocusBackend, WindowRole,
};

pub use layout::{
    WindowRoleRegistry, compute_hover_popup_layout, compute_transient_popup_origin,
    logical_corner_radius, point_in_rect,
};

/// macOS AppKit and Accessibility focus arbitration and auxiliary popup host backend.
#[derive(Debug, Default)]
pub struct MacosWindowFocusBackend {
    roles: WindowRoleRegistry,
    hover_card_rect: Mutex<Option<PhysicalRect>>,
    saved_host: Mutex<Option<ForegroundWindowToken>>,
    bundle_cache: Mutex<HashMap<i32, String>>,
}

impl MacosWindowFocusBackend {
    pub fn new() -> Self {
        Self {
            roles: WindowRoleRegistry::new(),
            hover_card_rect: Mutex::new(None),
            saved_host: Mutex::new(None),
            bundle_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the last external foreground host saved prior to activating the ClipboardX panel.
    pub fn saved_foreground_host(&self) -> Option<ForegroundWindowToken> {
        self.saved_host.lock().ok().and_then(|g| *g)
    }

    /// Looks up the cached macOS bundle identifier associated with a captured process ID.
    pub fn cached_bundle_id(&self, pid: i32) -> Option<String> {
        self.bundle_cache
            .lock()
            .ok()
            .and_then(|map| map.get(&pid).cloned())
    }
}

impl WindowFocusBackend for MacosWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        #[cfg(target_os = "macos")]
        {
            focus_ax::query_active_window_info()
        }
        #[cfg(not(target_os = "macos"))]
        {
            ActiveWindowInfo::default()
        }
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        #[cfg(target_os = "macos")]
        {
            let token = focus_ax::capture_foreground_window(&self.bundle_cache);
            if let Some(tok) = token
                && let Ok(mut guard) = self.saved_host.lock()
            {
                *guard = Some(tok);
            }
            token
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        #[cfg(target_os = "macos")]
        {
            focus_ax::restore_foreground_window(token, &self.bundle_cache)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = token;
            Ok(())
        }
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        #[cfg(target_os = "macos")]
        {
            focus_ax::is_foreground_window(token)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = token;
            false
        }
    }

    fn is_foreground_target_elevated(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_own_process_foreground(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            focus_ax::is_own_process_foreground()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        #[cfg(target_os = "macos")]
        {
            focus_ax::list_running_desktop_apps()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Vec::new()
        }
    }

    fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect> {
        #[cfg(target_os = "macos")]
        {
            focus_ax::foreground_caret_screen_rect()
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn bring_main_to_front(&self, keep_topmost: bool) {
        #[cfg(target_os = "macos")]
        {
            popups::bring_main_to_front(
                &self.roles,
                &self.saved_host,
                &self.bundle_cache,
                keep_topmost,
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = keep_topmost;
        }
    }

    fn register_window_role(&self, role: WindowRole) -> Option<NativeWindowHandle> {
        #[cfg(target_os = "macos")]
        {
            popups::register_window_role(&self.roles, role)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = role;
            None
        }
    }

    fn reset_window_role(&self, role: WindowRole) {
        self.roles.unregister(role);
        if role == WindowRole::HoverPreview
            && let Ok(mut guard) = self.hover_card_rect.lock()
        {
            *guard = None;
        }
    }

    fn configure_tray_popup(
        &self,
        anchor: PhysicalPoint,
        visual_w: i32,
        visual_h: i32,
        shadow_margin: i32,
    ) {
        #[cfg(target_os = "macos")]
        {
            popups::configure_tray_popup(&self.roles, anchor, visual_w, visual_h, shadow_margin);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (anchor, visual_w, visual_h, shadow_margin);
        }
    }

    fn configure_pin_sticker(&self) {
        #[cfg(target_os = "macos")]
        {
            popups::configure_pin_sticker(&self.roles);
        }
    }

    fn position_hover_popup(&self, placement: HoverPopupPlacement) -> bool {
        #[cfg(target_os = "macos")]
        {
            popups::position_hover_popup(&self.roles, &self.hover_card_rect, placement)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = placement;
            false
        }
    }

    fn hide_hover_popup(&self) {
        #[cfg(target_os = "macos")]
        {
            popups::hide_hover_popup(&self.roles, &self.hover_card_rect);
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Ok(mut guard) = self.hover_card_rect.lock() {
                *guard = None;
            }
        }
    }

    fn activate_hover_popup(&self) {
        #[cfg(target_os = "macos")]
        {
            popups::activate_hover_popup(&self.roles);
        }
    }

    fn restore_main_focus_from_hover(&self) {
        #[cfg(target_os = "macos")]
        {
            popups::restore_main_focus_from_hover(&self.roles);
        }
    }

    fn is_cursor_over_role(&self, role: WindowRole) -> Option<bool> {
        #[cfg(target_os = "macos")]
        {
            popups::is_cursor_over_role(&self.roles, &self.hover_card_rect, role)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = role;
            None
        }
    }

    fn subscribe_outside_click(&self, callback: OutsideClickCallback) -> SubscriptionGuard {
        #[cfg(target_os = "macos")]
        {
            popups::subscribe_outside_click(callback)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = callback;
            SubscriptionGuard::noop()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_initializes_with_empty_saved_host_and_safe_defaults() {
        let backend = MacosWindowFocusBackend::new();
        assert!(backend.saved_foreground_host().is_none());
        assert!(!backend.is_foreground_target_elevated(ForegroundWindowToken(42)));
        let _guard = backend.subscribe_outside_click(Box::new(|| {}));
    }
}
