#![allow(unsafe_code)]

//! Linux X11 / EWMH [`WindowFocusBackend`] implementation.
//!
//! Tracks active external applications (`_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_NET_WM_NAME`,
//! `_NET_CLIENT_LIST`, `_NET_WM_STATE_FULLSCREEN`), verifies and restores foreground focus
//! (`_NET_ACTIVE_WINDOW` + `XSetInputFocus`), and positions/hit-tests the hover-preview and
//! tray popups via `cbx_model::{global_window_roles, global_window_chrome}`.

#[cfg(target_os = "linux")]
mod x11_ffi;

use cbx_model::{
    ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, ScreenRect,
    WindowRole, global_window_chrome, global_window_roles,
};
use cbx_plat_window_focus::WindowFocusBackend;

/// Isolated Linux X11 foreground focus tracking and auxiliary popup coordination backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxX11WindowFocusBackend;

impl LinuxX11WindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Parses X11 `WM_CLASS` property bytes (`instance\0class\0`) into `(instance, class_name)`.
pub fn parse_wm_class_bytes(bytes: &[u8]) -> (Option<String>, Option<String>) {
    let mut parts = bytes
        .split(|&b| b == 0)
        .filter(|seg| !seg.is_empty())
        .map(|seg| String::from_utf8_lossy(seg).trim().to_owned())
        .filter(|s| !s.is_empty());
    let instance = parts.next();
    let class_name = parts.next();
    (instance, class_name)
}

/// Parses EWMH `_NET_WORKAREA` 4-tuples `(x, y, width, height)` into `(left, top, right, bottom)`.
pub fn parse_net_workarea_quads(values: &[u64]) -> Vec<ScreenRect> {
    values
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|&[raw_x, raw_y, raw_w, raw_h]| {
            let x = i32::try_from(raw_x).ok()?;
            let y = i32::try_from(raw_y).ok()?;
            let w = i32::try_from(raw_w).ok()?;
            let h = i32::try_from(raw_h).ok()?;
            (w > 0 && h > 0).then(|| (x, y, x.saturating_add(w), y.saturating_add(h)))
        })
        .collect()
}

/// Resolves canonical `(app_name, app_id)` from `WM_CLASS` and `/proc/<pid>/comm`.
pub fn resolve_x11_app_identity(
    instance: Option<String>,
    class_name: Option<String>,
    proc_comm: Option<String>,
) -> (Option<String>, Option<String>) {
    let app_name = class_name
        .or_else(|| proc_comm.clone())
        .or_else(|| instance.clone());
    let app_id = instance.or(proc_comm);
    (app_name, app_id)
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::BTreeSet;
    use std::ffi::c_ulong;

    use cbx_model::{
        ActiveWindowInfo, BASE_DPI, ForegroundWindowToken, HoverPopupPlacement, PlatformError,
        RoundedBox, ScreenRect, WindowRole, compute_hover_popup_layout,
        compute_transient_popup_origin, global_window_chrome, global_window_roles,
        intersect_monitor_with_workarea, point_in_rect, rect_covers_display,
        select_work_area_for_point,
    };

    use super::{parse_net_workarea_quads, parse_wm_class_bytes, resolve_x11_app_identity};
    use crate::x11_ffi::{
        FocusX11Conn, XA_CARDINAL, XA_WINDOW, u64_to_ulong, ulong_to_usize, usize_to_ulong,
        with_x11,
    };

    fn read_proc_comm(pid: u32) -> Option<String> {
        let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    fn find_own_window_for_role(conn: &mut FocusX11Conn, role: WindowRole) -> Option<c_ulong> {
        let self_pid = std::process::id();
        let roles = global_window_roles();
        if let Some(active) = conn.active_window()
            && conn.window_pid(active) == Some(self_pid)
            && !roles.is_reserved_for_other_role(ulong_to_usize(active), role)
        {
            return Some(active);
        }
        let client_list_atom = conn.atom("_NET_CLIENT_LIST");
        let clients = conn.read_u64_prop(conn.root(), client_list_atom, XA_WINDOW);
        for &raw in clients.iter().rev() {
            let win = u64_to_ulong(raw);
            if win != 0
                && conn.window_pid(win) == Some(self_pid)
                && !roles.is_reserved_for_other_role(ulong_to_usize(win), role)
            {
                return Some(win);
            }
        }
        None
    }

    fn resolve_role(conn: &mut FocusX11Conn, role: WindowRole) -> Option<c_ulong> {
        let roles = global_window_roles();
        let cached = usize_to_ulong(roles.get(role));
        if cached != 0 && conn.window_rect(cached).is_some() {
            return Some(cached);
        }
        if role == WindowRole::Main
            && let Some(found) = find_own_window_for_role(conn, role)
        {
            roles.register(role, ulong_to_usize(found));
            return Some(found);
        }
        None
    }

    fn query_all_monitor_work_areas(conn: &mut FocusX11Conn) -> Vec<ScreenRect> {
        let net_workarea_atom = conn.atom("_NET_WORKAREA");
        let global_workarea = parse_net_workarea_quads(&conn.read_u64_prop(
            conn.root(),
            net_workarea_atom,
            XA_CARDINAL,
        ))
        .into_iter()
        .next();

        if let Some(monitors) = conn.query_xrandr_monitors() {
            let areas: Vec<ScreenRect> = monitors
                .into_iter()
                .map(|rect| match global_workarea {
                    Some(wa) => intersect_monitor_with_workarea(rect, wa),
                    None => rect,
                })
                .collect();
            if !areas.is_empty() {
                return areas;
            }
        }

        if let Some(wa) = global_workarea {
            return vec![wa];
        }

        match conn.default_screen_dimensions() {
            Some((w, h)) => vec![(0, 0, w, h)],
            None => Vec::new(),
        }
    }

    pub(super) fn query_active_window_info() -> ActiveWindowInfo {
        with_x11(|conn| {
            let Some(win) = conn.active_window() else {
                return ActiveWindowInfo::default();
            };
            let wm_class_atom = conn.atom("WM_CLASS");
            let (instance, class_name) =
                parse_wm_class_bytes(&conn.read_bytes_prop(win, wm_class_atom));
            let proc_comm = conn.window_pid(win).and_then(read_proc_comm);
            let (app_name, app_id) = resolve_x11_app_identity(instance, class_name, proc_comm);
            let window_title = conn.read_window_title(win);
            ActiveWindowInfo {
                app_name,
                app_id,
                window_title,
            }
        })
        .unwrap_or_default()
    }

    pub(super) fn capture_foreground_window() -> Option<ForegroundWindowToken> {
        with_x11(|conn| {
            let win = conn.active_window()?;
            let raw = ulong_to_usize(win);
            if conn.window_pid(win) == Some(std::process::id())
                || global_window_roles().role_of(raw).is_some()
            {
                return None;
            }
            Some(ForegroundWindowToken(raw as isize))
        })
        .flatten()
    }

    pub(super) fn restore_foreground_window(
        token: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        let raw = token.0 as usize;
        if raw == 0 {
            return Ok(());
        }
        let win = usize_to_ulong(raw);
        let restored = with_x11(|conn| {
            conn.activate_window(win);
        })
        .is_some();
        if restored {
            Ok(())
        } else {
            Err(PlatformError::Unsupported(
                "X11 display unavailable for focus restoration".to_owned(),
            ))
        }
    }

    pub(super) fn is_foreground_window(token: ForegroundWindowToken) -> bool {
        let raw = token.0 as usize;
        if raw == 0 {
            return false;
        }
        let target = usize_to_ulong(raw);
        with_x11(|conn| conn.active_window() == Some(target)).unwrap_or(false)
    }

    pub(super) fn is_own_process_foreground() -> bool {
        with_x11(|conn| {
            let Some(active) = conn.active_window() else {
                return false;
            };
            conn.window_pid(active) == Some(std::process::id())
                || global_window_roles()
                    .role_of(ulong_to_usize(active))
                    .is_some()
        })
        .unwrap_or(false)
    }

    pub(super) fn list_running_desktop_apps() -> Vec<String> {
        with_x11(|conn| {
            let self_pid = std::process::id();
            let client_list_atom = conn.atom("_NET_CLIENT_LIST");
            let wm_class_atom = conn.atom("WM_CLASS");
            let clients = conn.read_u64_prop(conn.root(), client_list_atom, XA_WINDOW);
            let mut names = BTreeSet::new();
            for raw in clients {
                let win = u64_to_ulong(raw);
                if win == 0 || conn.window_pid(win) == Some(self_pid) {
                    continue;
                }
                let (instance, class_name) =
                    parse_wm_class_bytes(&conn.read_bytes_prop(win, wm_class_atom));
                let label = class_name
                    .or_else(|| conn.window_pid(win).and_then(read_proc_comm))
                    .or(instance);
                if let Some(name) = label
                    && !name.eq_ignore_ascii_case("clipboardx")
                    && !name.eq_ignore_ascii_case("clipboardx-app")
                {
                    names.insert(name);
                }
            }
            names.into_iter().collect()
        })
        .unwrap_or_default()
    }

    pub(super) fn is_fullscreen_app_active() -> bool {
        with_x11(|conn| {
            let Some(win) = conn.active_window() else {
                return false;
            };
            if conn.window_pid(win) == Some(std::process::id())
                || global_window_roles().role_of(ulong_to_usize(win)).is_some()
            {
                return false;
            }
            if conn.window_has_net_wm_state(win, "_NET_WM_STATE_FULLSCREEN") {
                return true;
            }
            let Some(win_rect) = conn.window_rect(win) else {
                return false;
            };
            if let Some(monitors) = conn.query_xrandr_monitors() {
                return monitors
                    .into_iter()
                    .any(|mon| rect_covers_display(win_rect, mon, 2));
            }
            if let Some((w, h)) = conn.default_screen_dimensions() {
                return rect_covers_display(win_rect, (0, 0, w, h), 2);
            }
            false
        })
        .unwrap_or(false)
    }

    pub(super) fn register_hover_preview_window() {
        let _ = with_x11(|conn| {
            if let Some(win) = find_own_window_for_role(conn, WindowRole::HoverPreview) {
                global_window_roles().register(WindowRole::HoverPreview, ulong_to_usize(win));
                conn.set_window_skip_taskbar_and_pager(win);
            }
        });
    }

    pub(super) fn register_tray_popup_window() {
        let _ = with_x11(|conn| {
            if let Some(win) = find_own_window_for_role(conn, WindowRole::TrayMenu) {
                global_window_roles().register(WindowRole::TrayMenu, ulong_to_usize(win));
                conn.set_window_skip_taskbar_and_pager(win);
            }
        });
    }

    pub(super) fn configure_transient_popup_window(
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        global_window_chrome().set_tray_shadow_margin_phys(phys_shadow_margin);
        let _ = with_x11(|conn| {
            let Some(win) = resolve_role(conn, WindowRole::TrayMenu) else {
                return;
            };
            let areas = query_all_monitor_work_areas(conn);
            let work = select_work_area_for_point(&areas, phys_anchor_x, phys_anchor_y)
                .or_else(|| {
                    conn.query_pointer_root()
                        .and_then(|(cx, cy)| select_work_area_for_point(&areas, cx, cy))
                })
                .unwrap_or((0, 0, 1920, 1080));
            let (x, y) = compute_transient_popup_origin(
                phys_anchor_x,
                phys_anchor_y,
                phys_visual_w,
                phys_visual_h,
                work,
                phys_shadow_margin.max(8),
            );
            conn.set_window_above(win, true);
            conn.set_window_skip_taskbar_and_pager(win);
            conn.move_resize_window(win, x, y, phys_visual_w, phys_visual_h);
            conn.map_raised(win);
            conn.activate_window(win);
        });
    }

    pub(super) fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
        with_x11(|conn| {
            let Some(main_win) = resolve_role(conn, WindowRole::Main) else {
                return true;
            };
            let Some(outer_main) = conn.window_rect(main_win) else {
                return true;
            };
            let margin = global_window_chrome().main_shadow_margin_phys(BASE_DPI);
            let main_rect = if outer_main.2 - outer_main.0 > margin * 2
                && outer_main.3 - outer_main.1 > margin * 2
            {
                (
                    outer_main.0 + margin,
                    outer_main.1 + margin,
                    outer_main.2 - margin,
                    outer_main.3 - margin,
                )
            } else {
                outer_main
            };
            let areas = query_all_monitor_work_areas(conn);
            let work = select_work_area_for_point(
                &areas,
                main_rect.0 + (main_rect.2 - main_rect.0) / 2,
                main_rect.1 + (main_rect.3 - main_rect.1) / 2,
            )
            .unwrap_or((0, 0, 1920, 1080));
            let ((canvas_x, canvas_y), on_left, card_rect) =
                compute_hover_popup_layout(main_rect, work, placement);
            global_window_chrome().set_hover_card_rect_phys(Some(card_rect));
            if let Some(win) = resolve_role(conn, WindowRole::HoverPreview) {
                conn.set_window_above(win, true);
                conn.set_window_skip_taskbar_and_pager(win);
                conn.move_resize_window(
                    win,
                    canvas_x,
                    canvas_y,
                    placement.phys_canvas_w,
                    placement.phys_canvas_h,
                );
                conn.map_raised(win);
            }
            on_left
        })
        .unwrap_or(true)
    }

    pub(super) fn hide_hover_preview_popup() {
        restore_main_window_focus_from_hover_preview();
        global_window_chrome().set_hover_card_rect_phys(None);
        let _ = with_x11(|conn| {
            if let Some(win) = resolve_role(conn, WindowRole::HoverPreview) {
                conn.unmap_window(win);
            }
        });
    }

    pub(super) fn activate_hover_preview_popup() {
        let _ = with_x11(|conn| {
            let Some(active) = conn.active_window() else {
                return;
            };
            if conn.window_pid(active) != Some(std::process::id())
                && global_window_roles()
                    .role_of(ulong_to_usize(active))
                    .is_none()
            {
                return;
            }
            if let Some(win) = resolve_role(conn, WindowRole::HoverPreview) {
                conn.activate_window(win);
            }
        });
    }

    pub(super) fn restore_main_window_focus_from_hover_preview() {
        let preview = usize_to_ulong(global_window_roles().get(WindowRole::HoverPreview));
        if preview == 0 {
            return;
        }
        let _ = with_x11(|conn| {
            if conn.active_window() == Some(preview)
                && let Some(main) = resolve_role(conn, WindowRole::Main)
            {
                conn.activate_window(main);
            }
        });
    }

    pub(super) fn is_cursor_over_main_window() -> Option<bool> {
        let chrome = global_window_chrome();
        let margin = chrome.main_shadow_margin_phys(BASE_DPI);
        let radius = chrome.main_corner_radius_phys(BASE_DPI);
        with_x11(|conn| {
            let win = resolve_role(conn, WindowRole::Main)?;
            let outer = conn.window_rect(win)?;
            let (cx, cy) = conn.query_pointer_root()?;
            let rect = if outer.2 - outer.0 > margin * 2 && outer.3 - outer.1 > margin * 2 {
                (
                    outer.0 + margin,
                    outer.1 + margin,
                    outer.2 - margin,
                    outer.3 - margin,
                )
            } else {
                outer
            };
            Some(RoundedBox::from_rect(rect, radius).contains_point(cx, cy, true))
        })
        .flatten()
    }

    pub(super) fn is_cursor_over_hover_preview() -> Option<bool> {
        let cached_card = global_window_chrome().hover_card_rect_phys();
        with_x11(|conn| {
            let (cx, cy) = conn.query_pointer_root()?;
            if let Some(rect) = cached_card {
                return Some(point_in_rect(rect, cx, cy));
            }
            let win = resolve_role(conn, WindowRole::HoverPreview)?;
            let rect = conn.window_rect(win)?;
            Some(point_in_rect(rect, cx, cy))
        })
        .flatten()
    }

    pub(super) fn is_cursor_over_tray_menu() -> Option<bool> {
        let margin = global_window_chrome().tray_shadow_margin_phys();
        with_x11(|conn| {
            let win = resolve_role(conn, WindowRole::TrayMenu)?;
            let outer = conn.window_rect(win)?;
            let (cx, cy) = conn.query_pointer_root()?;
            let rect = if outer.2 - outer.0 > margin * 2 && outer.3 - outer.1 > margin * 2 {
                (
                    outer.0 + margin,
                    outer.1 + margin,
                    outer.2 - margin,
                    outer.3 - margin,
                )
            } else {
                outer
            };
            Some(point_in_rect(rect, cx, cy))
        })
        .flatten()
    }
}

impl WindowFocusBackend for LinuxX11WindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        #[cfg(target_os = "linux")]
        {
            imp::query_active_window_info()
        }
        #[cfg(not(target_os = "linux"))]
        {
            ActiveWindowInfo::default()
        }
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        #[cfg(target_os = "linux")]
        {
            imp::capture_foreground_window()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        #[cfg(target_os = "linux")]
        {
            imp::restore_foreground_window(token)
        }
        #[cfg(not(target_os = "linux"))]
        {
            if token.0 == 0 {
                Ok(())
            } else {
                Err(PlatformError::Unsupported(
                    "Linux X11 focus restoration unavailable on non-Linux target".to_owned(),
                ))
            }
        }
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_foreground_window(token)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = token;
            false
        }
    }

    fn is_own_process_foreground(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_own_process_foreground()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        #[cfg(target_os = "linux")]
        {
            imp::list_running_desktop_apps()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn is_fullscreen_app_active(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_fullscreen_app_active()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn register_hover_preview_window(&self) {
        #[cfg(target_os = "linux")]
        imp::register_hover_preview_window();
    }

    fn reset_hover_preview_window(&self) {
        global_window_roles().unregister(WindowRole::HoverPreview);
        global_window_chrome().set_hover_card_rect_phys(None);
    }

    fn register_tray_popup_window(&self) {
        #[cfg(target_os = "linux")]
        imp::register_tray_popup_window();
    }

    fn reset_tray_popup_window(&self) {
        global_window_roles().unregister(WindowRole::TrayMenu);
        global_window_chrome().set_tray_shadow_margin_phys(0);
    }

    fn configure_transient_popup_window(
        &self,
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        #[cfg(target_os = "linux")]
        imp::configure_transient_popup_window(
            phys_anchor_x,
            phys_anchor_y,
            phys_visual_w,
            phys_visual_h,
            phys_shadow_margin,
        );
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (phys_anchor_x, phys_anchor_y, phys_visual_w, phys_visual_h);
            global_window_chrome().set_tray_shadow_margin_phys(phys_shadow_margin);
        }
    }

    fn position_hover_preview_popup(&self, placement: HoverPopupPlacement) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::position_hover_preview_popup(placement)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = placement;
            true
        }
    }

    fn hide_hover_preview_popup(&self) {
        #[cfg(target_os = "linux")]
        imp::hide_hover_preview_popup();
        #[cfg(not(target_os = "linux"))]
        global_window_chrome().set_hover_card_rect_phys(None);
    }

    fn activate_hover_preview_popup(&self) {
        #[cfg(target_os = "linux")]
        imp::activate_hover_preview_popup();
    }

    fn restore_main_window_focus_from_hover_preview(&self) {
        #[cfg(target_os = "linux")]
        imp::restore_main_window_focus_from_hover_preview();
    }

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        #[cfg(target_os = "linux")]
        {
            imp::is_cursor_over_main_window()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        #[cfg(target_os = "linux")]
        {
            imp::is_cursor_over_hover_preview()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn is_cursor_over_tray_menu(&self) -> Option<bool> {
        #[cfg(target_os = "linux")]
        {
            imp::is_cursor_over_tray_menu()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wm_class_identity_and_workarea_parsers_handle_edge_cases() {
        assert_eq!(
            parse_wm_class_bytes(b"alacritty\0Alacritty\0"),
            (Some("alacritty".to_owned()), Some("Alacritty".to_owned()))
        );
        assert_eq!(parse_wm_class_bytes(b"\0\0"), (None, None));
        assert_eq!(
            resolve_x11_app_identity(
                Some("code".to_owned()),
                Some("Code".to_owned()),
                Some("electron".to_owned())
            ),
            (Some("Code".to_owned()), Some("code".to_owned()))
        );
        assert_eq!(
            resolve_x11_app_identity(None, None, Some("kitty".to_owned())),
            (Some("kitty".to_owned()), Some("kitty".to_owned()))
        );
        assert_eq!(
            parse_net_workarea_quads(&[0, 28, 2560, 1412]),
            vec![(0, 28, 2560, 1440)]
        );
    }

    #[test]
    fn focus_backend_resets_popup_roles_and_degrades_safely() {
        let backend = LinuxX11WindowFocusBackend::new();
        assert_eq!(backend.foreground_caret_screen_rect(), None);
        assert!(!backend.is_foreground_target_elevated(ForegroundWindowToken(42)));
        assert!(!backend.is_foreground_window(ForegroundWindowToken(0)));
        assert!(
            backend
                .restore_foreground_window(ForegroundWindowToken(0))
                .is_ok()
        );

        global_window_roles().register(WindowRole::HoverPreview, 0x2222);
        global_window_chrome().set_hover_card_rect_phys(Some((10, 10, 210, 210)));
        backend.reset_hover_preview_window();
        assert_eq!(global_window_roles().get(WindowRole::HoverPreview), 0);
        assert_eq!(global_window_chrome().hover_card_rect_phys(), None);

        global_window_roles().register(WindowRole::TrayMenu, 0x3333);
        backend.configure_transient_popup_window(100, 100, 200, 240, 12);
        assert_eq!(global_window_chrome().tray_shadow_margin_phys(), 12);
        backend.reset_tray_popup_window();
        assert_eq!(global_window_roles().get(WindowRole::TrayMenu), 0);
        assert_eq!(global_window_chrome().tray_shadow_margin_phys(), 0);
    }
}
