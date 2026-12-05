#![forbid(unsafe_code)]

//! Pure-safe L4 assembly facade (`cbx-platform-bundle`): the ONLY crate in the workspace
//! permitted to link OS-specific L2 micro-crates via `#[cfg(target_os)]`.
//!
//! Exposes a single immutable [`PlatformBundle`] of trait objects so `cbx-engine`, `cbx-ocr`,
//! `cbx-updater`, and `cbx-app` remain 100% OS-agnostic and zero-`unsafe`.

use std::sync::Arc;

use cbx_model::PlatformCapabilities;
use cbx_plat_clipboard::ClipboardBackend;
use cbx_plat_desktop::DesktopIntegrationBackend;
use cbx_plat_display::DisplayBackend;
use cbx_plat_drag::NativeDragBackend;
use cbx_plat_input::InputAndHotkeyBackend;
use cbx_plat_system::SystemPlatformBackend;
use cbx_plat_window_focus::WindowFocusBackend;
use cbx_plat_window_frame::WindowFrameBackend;

/// Aggregated pure-safe handle to all 8 orthogonal platform capability backends.
#[derive(Clone)]
pub struct PlatformBundle {
    pub capabilities: PlatformCapabilities,
    pub window_frame: Arc<dyn WindowFrameBackend>,
    pub window_focus: Arc<dyn WindowFocusBackend>,
    pub display: Arc<dyn DisplayBackend>,
    pub clipboard: Arc<dyn ClipboardBackend>,
    pub input: Arc<dyn InputAndHotkeyBackend>,
    pub drag: Arc<dyn NativeDragBackend>,
    pub desktop: Arc<dyn DesktopIntegrationBackend>,
    pub system: Arc<dyn SystemPlatformBackend>,
}

impl PlatformBundle {
    /// Builds the live OS-native [`PlatformBundle`] for the current host desktop session.
    pub fn native() -> Self {
        #[cfg(target_os = "windows")]
        {
            let system = Arc::new(cbx_win_system::WinSystemBackend::new());
            let capabilities = system.detect_capabilities();
            Self {
                capabilities,
                window_frame: Arc::new(cbx_win_window_frame::WinWindowFrameBackend::new()),
                window_focus: Arc::new(cbx_win_window_focus::WinWindowFocusBackend::new()),
                display: Arc::new(cbx_win_display::WinDisplayBackend::new()),
                clipboard: Arc::new(cbx_win_clipboard::WinClipboardBackend::new()),
                input: Arc::new(cbx_win_input::WinInputBackend::new()),
                drag: Arc::new(cbx_win_drag::WinDragBackend::new()),
                desktop: Arc::new(cbx_win_desktop::WinDesktopBackend::new()),
                system,
            }
        }

        #[cfg(target_os = "macos")]
        {
            let system = Arc::new(cbx_macos_system::MacosSystemBackend::new());
            let capabilities = system.detect_capabilities();
            Self {
                capabilities,
                window_frame: Arc::new(cbx_macos_window_frame::MacosWindowFrameBackend::new()),
                window_focus: Arc::new(cbx_macos_window_focus::MacosWindowFocusBackend::new()),
                display: Arc::new(cbx_macos_display::MacosDisplayBackend::new()),
                clipboard: Arc::new(cbx_macos_clipboard::MacosClipboardBackend::new()),
                input: Arc::new(cbx_macos_input::MacosInputBackend::new()),
                drag: Arc::new(cbx_macos_drag::MacosDragBackend::new()),
                desktop: Arc::new(cbx_macos_desktop::MacosDesktopBackend::new()),
                system,
            }
        }

        #[cfg(target_os = "linux")]
        {
            let system = Arc::new(cbx_linux_system::LinuxSystemBackend::new());
            let capabilities = system.detect_capabilities();
            let display = Arc::new(cbx_linux_display::LinuxDisplayBackend::new());
            let desktop = Arc::new(cbx_linux_desktop::LinuxDesktopBackend::new());

            if capabilities.session.is_wayland() {
                let wl_win = Arc::new(cbx_linux_wayland_window::LinuxWaylandWindowBackend::new());
                let wl_io =
                    Arc::new(cbx_linux_wayland_input_drag::LinuxWaylandInputDragBackend::new());
                Self {
                    capabilities,
                    window_frame: wl_win.clone(),
                    window_focus: wl_win,
                    display,
                    clipboard: Arc::new(
                        cbx_linux_wayland_clipboard::LinuxWaylandClipboardBackend::new(),
                    ),
                    input: wl_io.clone(),
                    drag: wl_io,
                    desktop,
                    system,
                }
            } else {
                let x11_io = Arc::new(cbx_linux_x11_input_drag::LinuxX11InputDragBackend::new());
                Self {
                    capabilities,
                    window_frame: Arc::new(
                        cbx_linux_x11_window_frame::LinuxX11WindowFrameBackend::new(),
                    ),
                    window_focus: Arc::new(
                        cbx_linux_x11_window_focus::LinuxX11WindowFocusBackend::new(),
                    ),
                    display,
                    clipboard: Arc::new(cbx_linux_x11_clipboard::LinuxX11ClipboardBackend::new()),
                    input: x11_io.clone(),
                    drag: x11_io,
                    desktop,
                    system,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_bundle_assembles_cleanly_on_current_os() {
        let bundle = PlatformBundle::native();
        assert!(!bundle.capabilities.display_label().is_empty());
        assert!(
            bundle.clipboard.watch_mode().is_available()
                || bundle.capabilities.is_restricted_wayland()
        );
    }
}
