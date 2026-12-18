//! Pure domain window-role identifiers and Wayland `app_id` identity policy.

/// Reverse-DNS desktop-entry identity emitted on native Wayland so compositors match
/// `dev.clipboardx.ClipboardX.desktop` and XDG Desktop Portal `app_id` uniformly.
pub const WAYLAND_DESKTOP_APP_ID: &str = "dev.clipboardx.ClipboardX";

/// Explicit native and GPUI window identity roles owned by ClipboardX across all platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WindowRole {
    Main,
    HoverPreview,
    TrayMenu,
    PinSticker,
    FreezeCurtain,
}

/// Resolves `WindowOptions::app_id` for any ClipboardX GPUI window under the active compositor,
/// emitting [`WAYLAND_DESKTOP_APP_ID`] exclusively on native Wayland while leaving X11, Windows,
/// and macOS untouched.
pub fn wayland_window_app_id(compositor_name: &str, _role: WindowRole) -> Option<String> {
    (compositor_name == "Wayland").then(|| WAYLAND_DESKTOP_APP_ID.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_app_id_matches_only_native_wayland_across_all_roles() {
        for role in [
            WindowRole::Main,
            WindowRole::HoverPreview,
            WindowRole::TrayMenu,
            WindowRole::PinSticker,
            WindowRole::FreezeCurtain,
        ] {
            assert_eq!(
                wayland_window_app_id("Wayland", role),
                Some(WAYLAND_DESKTOP_APP_ID.to_owned())
            );
            assert_eq!(wayland_window_app_id("X11", role), None);
            assert_eq!(wayland_window_app_id("headless", role), None);
        }
    }
}
