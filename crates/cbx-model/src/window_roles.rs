//! Pure portable window-role identifiers and Wayland `app_id` identity constant.

/// Reverse-DNS desktop-entry identity emitted on native Wayland so compositors match
/// `dev.clipboardx.ClipboardX.desktop` and XDG Desktop Portal `app_id` uniformly.
pub const WAYLAND_DESKTOP_APP_ID: &str = "dev.clipboardx.ClipboardX";

/// Explicit native and GPUI window identity roles owned by ClipboardX across all platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowRole {
    Main,
    HoverPreview,
    TrayMenu,
    ContextPopup,
    ColorLoupe,
    PinSticker,
    FreezeCurtain,
}

impl WindowRole {
    /// Returns `true` when this role occupies the mutually exclusive transient popup chrome slot
    /// (custom tray menu, external row context menu, or screen color-loupe magnifier).
    pub const fn is_transient_popup(self) -> bool {
        matches!(self, Self::TrayMenu | Self::ContextPopup | Self::ColorLoupe)
    }
}
