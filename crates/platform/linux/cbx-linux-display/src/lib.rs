#![allow(unsafe_code)]

//! Linux X11 / XRandR [`DisplayBackend`] implementation with graceful pure-Wayland fallback.
//!
//! Combines `libXrandr` CRTC and monitor enumeration (`XRRGetScreenResourcesCurrent` /
//! `XRRGetCrtcInfo` and `XRRGetMonitors`) with EWMH `_NET_WORKAREA` intersections, and queries
//! global root pointer coordinates via `XQueryPointer`.

#[cfg(target_os = "linux")]
mod x11_ffi;

use cbx_model::{ScreenPoint, ScreenRect, intersect_monitor_with_workarea};
use cbx_plat_display::{DisplayBackend, parse_net_workarea_quads};

/// Isolated Linux display geometry and pointer coordinate backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxDisplayBackend;

impl LinuxDisplayBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Resolves per-monitor usable work areas by intersecting physical monitor rectangles with the
/// active EWMH `_NET_WORKAREA` desktop quad, falling back to default screen dimensions.
pub fn resolve_linux_monitor_work_areas(
    monitors: Option<&[ScreenRect]>,
    net_workarea_values: &[u64],
    default_screen: Option<(i32, i32)>,
) -> Vec<ScreenRect> {
    let global_workarea = parse_net_workarea_quads(net_workarea_values)
        .into_iter()
        .next();

    if let Some(mon_list) = monitors {
        let areas: Vec<ScreenRect> = mon_list
            .iter()
            .copied()
            .filter(|&(l, t, r, b)| r > l && b > t)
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

    match default_screen {
        Some((w, h)) if w > 0 && h > 0 => vec![(0, 0, w, h)],
        _ => Vec::new(),
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::c_ulong;

    use cbx_model::{
        ScreenPoint, ScreenRect, WindowRole, global_window_roles, select_work_area_for_point,
    };

    use super::resolve_linux_monitor_work_areas;
    use crate::x11_ffi::{
        DisplayX11Conn, XA_CARDINAL, XA_WINDOW, u64_to_ulong, ulong_to_usize, usize_to_ulong,
        with_x11,
    };

    fn find_own_main_window(conn: &mut DisplayX11Conn) -> Option<c_ulong> {
        let roles = global_window_roles();
        let cached = usize_to_ulong(roles.get(WindowRole::Main));
        if cached != 0 && conn.window_rect(cached).is_some() {
            return Some(cached);
        }

        let self_pid = std::process::id();
        if let Some(active) = conn.active_window()
            && conn.window_pid(active) == Some(self_pid)
            && !roles.is_reserved_for_other_role(ulong_to_usize(active), WindowRole::Main)
        {
            roles.register(WindowRole::Main, ulong_to_usize(active));
            return Some(active);
        }

        let client_list_atom = conn.atom("_NET_CLIENT_LIST");
        let clients = conn.read_u64_prop(conn.root(), client_list_atom, XA_WINDOW);
        for &raw in clients.iter().rev() {
            let win = u64_to_ulong(raw);
            if win != 0
                && conn.window_pid(win) == Some(self_pid)
                && !roles.is_reserved_for_other_role(ulong_to_usize(win), WindowRole::Main)
            {
                roles.register(WindowRole::Main, ulong_to_usize(win));
                return Some(win);
            }
        }
        None
    }

    fn query_all_monitor_work_areas_on(conn: &mut DisplayX11Conn) -> Vec<ScreenRect> {
        let net_workarea_atom = conn.atom("_NET_WORKAREA");
        let workarea_raw = conn.read_u64_prop(conn.root(), net_workarea_atom, XA_CARDINAL);
        let monitors = conn.query_xrandr_displays();
        resolve_linux_monitor_work_areas(
            monitors.as_deref(),
            &workarea_raw,
            conn.default_screen_dimensions(),
        )
    }

    pub(super) fn cursor_screen_pos() -> Option<ScreenPoint> {
        with_x11(|conn| conn.query_pointer_root()).flatten()
    }

    pub(super) fn all_monitor_work_areas() -> Vec<ScreenRect> {
        with_x11(query_all_monitor_work_areas_on).unwrap_or_default()
    }

    pub(super) fn monitor_work_area_at(phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        let areas = all_monitor_work_areas();
        select_work_area_for_point(&areas, phys_x, phys_y)
    }

    pub(super) fn main_window_monitor_work_area() -> Option<ScreenRect> {
        with_x11(|conn| {
            let win = find_own_main_window(conn)?;
            let (l, t, r, b) = conn.window_rect(win)?;
            let areas = query_all_monitor_work_areas_on(conn);
            select_work_area_for_point(&areas, l + (r - l) / 2, t + (b - t) / 2)
        })
        .flatten()
    }
}

impl DisplayBackend for LinuxDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
        #[cfg(target_os = "linux")]
        {
            imp::cursor_screen_pos()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
        #[cfg(target_os = "linux")]
        {
            imp::main_window_monitor_work_area()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    fn monitor_work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        #[cfg(target_os = "linux")]
        {
            imp::monitor_work_area_at(phys_x, phys_y)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (phys_x, phys_y);
            None
        }
    }

    fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
        #[cfg(target_os = "linux")]
        {
            imp::all_monitor_work_areas()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::select_work_area_for_point;

    use super::*;

    #[test]
    fn resolves_multi_monitor_work_areas_with_ewmh_panel_insets_and_fallbacks() {
        let monitors = [(0, 0, 1920, 1080), (1920, 0, 3840, 1080)];
        let net_workarea = [0, 32, 3840, 1048];
        let areas = resolve_linux_monitor_work_areas(Some(&monitors), &net_workarea, None);
        assert_eq!(areas, vec![(0, 32, 1920, 1080), (1920, 32, 3840, 1080)]);
        assert_eq!(
            select_work_area_for_point(&areas, 2500, 400),
            Some((1920, 32, 3840, 1080))
        );

        let fallback_wa = resolve_linux_monitor_work_areas(None, &[0, 28, 2560, 1412], None);
        assert_eq!(fallback_wa, vec![(0, 28, 2560, 1440)]);

        let fallback_screen = resolve_linux_monitor_work_areas(None, &[], Some((1920, 1080)));
        assert_eq!(fallback_screen, vec![(0, 0, 1920, 1080)]);

        let pure_wayland_empty = resolve_linux_monitor_work_areas(None, &[], None);
        assert!(pure_wayland_empty.is_empty());
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn non_linux_host_degrades_cleanly_without_panicking() {
        let backend = LinuxDisplayBackend::new();
        assert_eq!(backend.cursor_screen_pos(), None);
        assert_eq!(backend.cursor_screen_y(), None);
        assert_eq!(backend.main_window_monitor_work_area(), None);
        assert_eq!(backend.cursor_monitor_work_area(), None);
        assert_eq!(backend.monitor_work_area_at(100, 200), None);
        assert!(backend.all_monitor_work_areas().is_empty());
    }
}
