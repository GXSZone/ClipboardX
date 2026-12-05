#![forbid(unsafe_code)]

//! Platform contract: external foreground focus capture/restore,
//! event-driven outside-click observation, and auxiliary window role hosts
//! (HoverPreview, TrayMenu, PinSticker).

use cbx_model::{ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect};

/// Logical role assigned to an OS window owned by ClipboardX.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowRole {
    MainPanel,
    HoverPreview,
    TrayMenu,
    PinSticker,
}

/// Metadata describing the currently active external desktop window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveWindowInfo {
    pub app_name: Option<String>,
    pub window_title: Option<String>,
    pub process_id: Option<u32>,
}

/// Placement parameters for the non-activating hover preview popup beside the main panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverPopupPlacement {
    pub main_rect: PhysicalRect,
    pub row_top_y: i32,
    pub popup_width: i32,
    pub popup_height: i32,
    pub corner_radius: i32,
    pub shadow_margin: i32,
    pub gap: i32,
}

/// RAII subscription token cancelling an OS event hook when dropped.
pub struct SubscriptionGuard {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl SubscriptionGuard {
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn noop() -> Self {
        Self { on_drop: None }
    }
}

impl Drop for SubscriptionGuard {
    fn drop(&mut self) {
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

/// Callback invoked when the user clicks outside all ClipboardX windows.
pub type OutsideClickCallback = Box<dyn Fn() + Send + Sync>;

/// Single-responsibility OS backend contract for cross-process focus & auxiliary popup hosts.
pub trait WindowFocusBackend: Send + Sync {
    /// Queries metadata about the currently focused foreground desktop application.
    fn query_active_window_info(&self) -> ActiveWindowInfo;

    /// Captures and restores an external foreground window token for direct paste.
    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken>;
    fn restore_foreground_window(
        &self,
        token: ForegroundWindowToken,
    ) -> Result<(), cbx_model::PlatformError>;
    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool;
    fn is_foreground_target_elevated(&self, token: ForegroundWindowToken) -> bool;
    fn is_own_process_foreground(&self) -> bool;
    fn list_running_desktop_apps(&self) -> Vec<String>;
    fn foreground_caret_screen_rect(&self) -> Option<PhysicalRect>;

    /// Raises the main floating window to the visual front and requests focus.
    fn bring_main_to_front(&self, keep_topmost: bool);

    /// Registers or resets auxiliary window roles.
    fn register_window_role(&self, role: WindowRole) -> Option<NativeWindowHandle>;
    fn reset_window_role(&self, role: WindowRole);

    /// Configures transient popup / hover / sticker window native properties.
    fn configure_tray_popup(
        &self,
        anchor: PhysicalPoint,
        visual_w: i32,
        visual_h: i32,
        shadow_margin: i32,
    );
    fn configure_pin_sticker(&self);
    fn position_hover_popup(&self, placement: HoverPopupPlacement) -> bool;
    fn hide_hover_popup(&self);
    fn activate_hover_popup(&self);
    fn restore_main_focus_from_hover(&self);

    /// Cursor hit-test helpers across owned window roles.
    fn is_cursor_over_role(&self, role: WindowRole) -> Option<bool>;

    /// Subscribes to OS-native outside-click notifications for transient popups (zero polling).
    fn subscribe_outside_click(&self, callback: OutsideClickCallback) -> SubscriptionGuard;
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    #[test]
    fn subscription_guard_runs_cleanup_on_drop() {
        let called = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&called);
        {
            let _guard = SubscriptionGuard::new(move || flag.store(true, Ordering::SeqCst));
            assert!(!called.load(Ordering::SeqCst));
        }
        assert!(called.load(Ordering::SeqCst));
    }
}
