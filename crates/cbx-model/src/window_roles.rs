//! Pure domain window-role identifiers, deterministic native window handle tokens,
//! and Wayland `app_id` identity policy.

use std::num::{NonZeroIsize, NonZeroU32, NonZeroUsize};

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

/// Deterministic OS window/view handle extracted directly from `raw-window-handle`, eliminating
/// heuristic `EnumWindows` / `[NSApp windows]` / `_NET_CLIENT_LIST` guessing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeWindowHandle {
    /// Win32 `HWND` stored as a non-zero signed pointer integer.
    Win32Hwnd(NonZeroIsize),
    /// AppKit `NSView*` pointer stored as a non-zero address (resolved to `[view window]` in FFI).
    AppKitNsView(NonZeroUsize),
    /// X11 32-bit `Window` XID.
    X11Window(NonZeroU32),
    /// Native Wayland `wl_surface*` pointer address.
    WaylandSurface(NonZeroUsize),
}

impl NativeWindowHandle {
    /// Constructs a Win32 `HWND` handle when `raw != 0`.
    pub const fn from_win32_isize(raw: isize) -> Option<Self> {
        match NonZeroIsize::new(raw) {
            Some(nz) => Some(Self::Win32Hwnd(nz)),
            None => None,
        }
    }

    /// Constructs an AppKit `NSView*` handle when `raw != 0`.
    pub const fn from_appkit_ns_view(raw: usize) -> Option<Self> {
        match NonZeroUsize::new(raw) {
            Some(nz) => Some(Self::AppKitNsView(nz)),
            None => None,
        }
    }

    /// Constructs an X11 `Window` XID handle when `xid != 0`.
    pub const fn from_x11_window(xid: u32) -> Option<Self> {
        match NonZeroU32::new(xid) {
            Some(nz) => Some(Self::X11Window(nz)),
            None => None,
        }
    }

    /// Constructs a Wayland `wl_surface*` handle when `raw != 0`.
    pub const fn from_wayland_surface(raw: usize) -> Option<Self> {
        match NonZeroUsize::new(raw) {
            Some(nz) => Some(Self::WaylandSurface(nz)),
            None => None,
        }
    }

    /// Returns the non-zero pointer-sized token representing this handle inside `WindowRoleRegistry`
    /// on platforms where the handle directly names the OS window (`Win32Hwnd`, `X11Window`,
    /// `WaylandSurface`), or the `NSView*` pointer prior to AppKit `[view window]` resolution.
    pub const fn raw_token(self) -> usize {
        match self {
            Self::Win32Hwnd(nz) => nz.get() as usize,
            Self::AppKitNsView(nz) => nz.get(),
            Self::X11Window(nz) => nz.get() as usize,
            Self::WaylandSurface(nz) => nz.get(),
        }
    }
}

/// Origin classification of a low-level keyboard hook event (such as Windows `WH_KEYBOARD_LL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyInjectionKind {
    /// Physical hardware keyboard scan/virtual-key event (`LLKHF_INJECTED == 0`).
    Hardware,
    /// Event synthesized by an external keyboard remapping utility or macro tool
    /// (`LLKHF_INJECTED != 0` without ClipboardX's self-tag).
    ExternalInjected,
    /// Event synthesized by ClipboardX itself (`dwExtraInfo == CLIPBOARDX_MASK_EXTRA_INFO`).
    SelfSynthesized,
}

impl KeyInjectionKind {
    pub const fn is_self_synthesized(self) -> bool {
        matches!(self, Self::SelfSynthesized)
    }

    pub const fn is_external_injected(self) -> bool {
        matches!(self, Self::ExternalInjected)
    }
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
            WindowRole::ContextPopup,
            WindowRole::ColorLoupe,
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
        assert!(WindowRole::TrayMenu.is_transient_popup());
        assert!(WindowRole::ContextPopup.is_transient_popup());
        assert!(WindowRole::ColorLoupe.is_transient_popup());
        assert!(!WindowRole::Main.is_transient_popup());
        assert!(!WindowRole::HoverPreview.is_transient_popup());
    }

    #[test]
    fn native_window_handle_rejects_zero_and_roundtrips_raw_tokens() {
        assert_eq!(NativeWindowHandle::from_win32_isize(0), None);
        assert_eq!(NativeWindowHandle::from_appkit_ns_view(0), None);
        assert_eq!(NativeWindowHandle::from_x11_window(0), None);
        assert_eq!(NativeWindowHandle::from_wayland_surface(0), None);

        let hwnd = NativeWindowHandle::from_win32_isize(0x1234_5678);
        assert_eq!(hwnd.map(NativeWindowHandle::raw_token), Some(0x1234_5678));
        let x11 = NativeWindowHandle::from_x11_window(0x0420_0007);
        assert_eq!(x11.map(NativeWindowHandle::raw_token), Some(0x0420_0007));
    }
}
