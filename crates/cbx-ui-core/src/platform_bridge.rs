//! Zero-`target_os` desktop capability facade bridging [`cbx_platform::PlatformBundle`],
//! [`cbx_shell_fsm::policy`], and GPUI window shell interactions.

use std::num::NonZeroUsize;

use cbx_domain::{PlatformCapabilities, WindowResizeEdge, WindowRole};
use cbx_platform_shared::NativeWindowHandle;
use cbx_shell_fsm::uses_wayland_client_decorations;
use cbx_ui_primitives::{BorderlessWindowRoot, ui_weight_bold_for};
use gpui_kit::{
    AnyView, App, AppContext, Corners, Entity, FontWeight, ResizeEdge, Window,
    WindowBackgroundAppearance, WindowDecorations, WindowKind, WindowOptions, px,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

pub use cbx_runtime::platform_bundle::{
    PlatformBundle, capture_protection_supported, configure_background_child_command,
    effective_blur_behavior, global_platform_bundle, hover_popup_canvas_size,
    hover_popup_shadow_margin, is_panel_initially_focused, live_capabilities,
    needs_window_active_poll, platform_meta_key_label, prefer_semibold_for_ui_bold,
    primary_modifier_is_command, primary_shortcut_modifier_label, resolve_panel_focus,
    resolve_runtime_platform_bundle, resolve_window_role_app_id,
    should_poll_hover_preview_activation, should_remember_window_on_launch, static_capabilities,
    supports_edge_capsule_docking, supports_trusted_vault_keyring, uses_custom_hover_popup_shadow,
    uses_fixed_hover_popup_canvas, uses_strict_os_foreground_focus,
    uses_toolkit_window_move_for_blind_drag, window_shadow_margin,
};

/// Returns the heading font weight appropriate for the active OS rasterizer.
pub fn ui_weight_bold() -> FontWeight {
    ui_weight_bold_for(prefer_semibold_for_ui_bold())
}

/// Resolves the GPUI [`WindowKind`] for the main floating panel.
///
/// Linux X11 uses WM-managed [`WindowKind::Floating`] (paired with Motif borderless hints and
/// EWMH utility/skip-taskbar states) so window managers natively track `_NET_ACTIVE_WINDOW`,
/// drive 8-edge `_NET_WM_MOVERESIZE`, and keep IME and fullscreen stacking intact. Windows,
/// macOS, and Wayland keep [`WindowKind::PopUp`].
pub fn main_panel_window_kind_for(caps: &PlatformCapabilities) -> WindowKind {
    if caps.uses_floating_main_panel_window() {
        WindowKind::Floating
    } else {
        WindowKind::PopUp
    }
}

/// Returns the GPUI [`WindowKind`] for the active platform's main floating panel.
pub fn main_panel_window_kind() -> WindowKind {
    main_panel_window_kind_for(static_capabilities())
}

/// Extracts the OS-native window/view handle directly from a live GPUI [`Window`] via
/// `raw-window-handle` (`0.6`) with zero unsafe code, zero `#[cfg(target_os)]`, and zero
/// heuristic window-tree enumeration.
///
/// Headless virtual test windows (`TestAppContext`) carry no native handle and return `None`.
pub fn extract_native_window_handle(window: &Window) -> Option<NativeWindowHandle> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(NativeWindowHandle::Win32Hwnd(win32.hwnd)),
        RawWindowHandle::AppKit(appkit) => NonZeroUsize::new(appkit.ns_view.as_ptr() as usize)
            .map(NativeWindowHandle::AppKitNsView),
        RawWindowHandle::Xcb(xcb) => Some(NativeWindowHandle::X11Window(xcb.window)),
        RawWindowHandle::Xlib(xlib) => xlib_window_handle(xlib.window),
        RawWindowHandle::Wayland(wl) => {
            NonZeroUsize::new(wl.surface.as_ptr() as usize).map(NativeWindowHandle::WaylandSurface)
        }
        _ => None,
    }
}

fn xlib_window_handle(xid: impl TryInto<u32>) -> Option<NativeWindowHandle> {
    NativeWindowHandle::from_x11_window(xid.try_into().ok()?)
}

/// Extracts `window`'s [`NativeWindowHandle`] and binds it explicitly to `role` on `window_frame`.
pub fn bind_gpui_frame_window_role(
    platform: &PlatformBundle,
    role: WindowRole,
    window: &Window,
) -> Option<NativeWindowHandle> {
    let handle = extract_native_window_handle(window)?;
    platform.window_frame.bind_window_role(role, handle);
    Some(handle)
}

/// Extracts `window`'s [`NativeWindowHandle`] and binds it explicitly to popup `role` on `window_focus`.
pub fn bind_gpui_popup_window_role(
    platform: &PlatformBundle,
    role: WindowRole,
    window: &Window,
) -> Option<NativeWindowHandle> {
    let handle = extract_native_window_handle(window)?;
    platform.window_focus.bind_popup_window_role(role, handle);
    Some(handle)
}

/// Initiates an interactive borderless window resize using the platform-preferred mechanism.
pub fn start_borderless_window_resize(
    native_edge: WindowResizeEdge,
    gpui_edge: ResizeEdge,
    window: &mut Window,
) {
    if static_capabilities().native_window_resize {
        global_platform_bundle()
            .window_frame
            .begin_native_window_resize(native_edge);
    } else {
        window.start_window_resize(gpui_edge);
    }
}

/// Initiates interactive dragging for a frameless pin sticker window when driven by GPUI.
pub fn start_sticker_window_drag(window: &mut Window) {
    if static_capabilities().toolkit_window_move_for_stickers {
        window.start_window_move();
    }
}

/// Resolves `WindowOptions::window_decorations` for borderless transparent GPUI windows.
///
/// On native Wayland, keeping `WindowDecorations::Client` throughout the window's lifetime both
/// keeps `is_transparent()` continuously `true` (avoiding redundant Vulkan/Wgpu pipeline rebuilds)
/// and ensures compositors supporting `xdg-decoration-unstable-v1` (KDE KWin, Hyprland, Sway)
/// never attach server-side titlebars or window frames. X11, Windows, and macOS leave `None`.
pub fn resolve_initial_borderless_decorations(compositor_name: &str) -> Option<WindowDecorations> {
    uses_wayland_client_decorations(compositor_name).then_some(WindowDecorations::Client)
}

/// Applies shared borderless transparent chrome options (`titlebar = None`,
/// `WindowBackgroundAppearance::Transparent`, and persistent Wayland `WindowDecorations::Client`).
pub fn apply_borderless_window_chrome(
    mut options: WindowOptions,
    compositor_name: &str,
) -> WindowOptions {
    options.titlebar = None;
    options.window_background = WindowBackgroundAppearance::Transparent;
    options.window_decorations = resolve_initial_borderless_decorations(compositor_name);
    options
}

/// Mounts `view` inside ClipboardX's unified [`BorderlessWindowRoot`] with zero client inset and
/// compositor corner radii, bypassing `gpui-component`'s `WindowBorder` 20px Linux CSD inset.
pub fn mount_borderless_window_root(
    view: impl Into<AnyView>,
    corner_radius_logical: f32,
    window: &mut Window,
    cx: &mut App,
) -> Entity<BorderlessWindowRoot> {
    let clamped_radius = corner_radius_logical.max(0.0);
    window.set_client_inset(px(0.0));
    window.set_client_corner_radii(Corners::all(px(clamped_radius)));
    cx.new(|cx| BorderlessWindowRoot::new(view, window, cx).corner_radius(clamped_radius))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xlib_window_handles_accept_both_abi_widths_without_truncating() {
        let expected = NativeWindowHandle::from_x11_window(u32::MAX);
        assert_eq!(xlib_window_handle(u32::MAX), expected);
        assert_eq!(xlib_window_handle(u64::from(u32::MAX)), expected);
        assert_eq!(xlib_window_handle(0_u32), None);
        assert_eq!(xlib_window_handle(u64::from(u32::MAX) + 1), None);
    }

    #[test]
    fn borderless_chrome_avoids_wayland_opaque_bounce_without_affecting_other_backends() {
        assert_eq!(
            resolve_initial_borderless_decorations("Wayland"),
            Some(WindowDecorations::Client)
        );
        for other in ["X11", "headless", ""] {
            assert_eq!(resolve_initial_borderless_decorations(other), None);
        }

        let wayland_opts = apply_borderless_window_chrome(
            WindowOptions {
                kind: gpui_kit::WindowKind::PopUp,
                ..Default::default()
            },
            "Wayland",
        );
        assert_eq!(
            wayland_opts.window_decorations,
            Some(WindowDecorations::Client)
        );
        assert_eq!(
            wayland_opts.window_background,
            WindowBackgroundAppearance::Transparent
        );
        assert!(wayland_opts.titlebar.is_none());
        assert_eq!(wayland_opts.kind, gpui_kit::WindowKind::PopUp);

        let x11_opts = apply_borderless_window_chrome(WindowOptions::default(), "X11");
        assert_eq!(x11_opts.window_decorations, None);
        assert_eq!(
            main_panel_window_kind_for(&PlatformCapabilities::linux_x11()),
            WindowKind::Floating
        );
        assert_eq!(
            main_panel_window_kind_for(&PlatformCapabilities::windows_desktop()),
            WindowKind::PopUp
        );
        assert_eq!(
            main_panel_window_kind_for(&PlatformCapabilities::macos_cocoa(false)),
            WindowKind::PopUp
        );
        assert_eq!(
            main_panel_window_kind_for(&PlatformCapabilities::linux_wayland(
                false,
                cbx_domain::ClipboardWatchMode::EventDriven,
            )),
            WindowKind::PopUp
        );
        assert_eq!(
            x11_opts.window_background,
            WindowBackgroundAppearance::Transparent
        );
        assert!(x11_opts.titlebar.is_none());
    }

    #[cfg_attr(
        not(debug_assertions),
        ignore = "GPUI debug selectors stripped in release"
    )]
    #[gpui_kit::test]
    fn counterexample_borderless_window_root_keeps_zero_client_inset_without_window_border(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::prelude::*;
        use gpui_kit::{Context, Render, VisualTestContext, div, size};

        struct ProbeSurface;
        impl Render for ProbeSurface {
            fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl IntoElement {
                div()
                    .debug_selector(|| "borderless-probe-surface".to_owned())
                    .size_full()
            }
        }

        cx.update(cbx_ui_primitives::init_gpui_kit_with_fonts);
        let handle = cx.open_window(size(px(420.0), px(300.0)), move |window, cx| {
            let view = cx.new(|_| ProbeSurface);
            BorderlessWindowRoot::new(view, window, cx).corner_radius(14.0)
        });
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.update(|window, cx| {
            let _ = window.draw(cx);
            assert_eq!(window.client_inset(), Some(px(0.0)));
        });
        let probe_bounds = vcx
            .debug_bounds("borderless-probe-surface")
            .expect("probe surface must render inside BorderlessWindowRoot");
        assert_eq!(probe_bounds.origin.x, px(0.0));
        assert_eq!(probe_bounds.origin.y, px(0.0));
        assert_eq!(probe_bounds.size.width, px(420.0));
        assert_eq!(probe_bounds.size.height, px(300.0));
    }
}
