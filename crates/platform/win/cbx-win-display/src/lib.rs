#![allow(unsafe_code)]

//! Windows multi-monitor HiDPI display work-area discovery and physical pointer geometry queries.

use cbx_model::{ScreenPoint, ScreenRect};
use cbx_plat_display::DisplayBackend;

/// Windows native implementation of [`DisplayBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinDisplayBackend;

impl WinDisplayBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod win_impl {
    use cbx_model::{ScreenPoint, ScreenRect, WindowRole, global_window_roles};
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MonitorFromPoint, MonitorFromWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, IsWindow};
    use windows::core::BOOL;

    pub(super) fn cursor_screen_pos() -> Option<ScreenPoint> {
        let mut pt = POINT::default();
        // SAFETY: `GetCursorPos` writes physical screen cursor coordinates into a stack `POINT`.
        if unsafe { GetCursorPos(&mut pt).is_ok() } {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }

    pub(super) fn main_window_monitor_work_area() -> Option<ScreenRect> {
        let roles = global_window_roles();
        let raw = roles.get(WindowRole::Main);
        if raw == 0 {
            return None;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Validates `hwnd` liveness via `IsWindow`, then queries its monitor work area.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                roles.unregister(WindowRole::Main);
                return None;
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let w = info.rcWork;
                Some((w.left, w.top, w.right, w.bottom))
            } else {
                None
            }
        }
    }

    pub(super) fn monitor_work_area_at(phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        let pt = POINT {
            x: phys_x,
            y: phys_y,
        };
        // SAFETY: Read-only Win32 monitor query for the requested physical screen point.
        unsafe {
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let w = info.rcWork;
                Some((w.left, w.top, w.right, w.bottom))
            } else {
                None
            }
        }
    }

    pub(super) fn all_monitor_work_areas() -> Vec<ScreenRect> {
        unsafe extern "system" fn enum_monitors_cb(
            hmonitor: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            // SAFETY: `lparam` points to the stack-pinned `Vec` for the duration of `EnumDisplayMonitors`.
            let out = unsafe { &mut *(lparam.0 as *mut Vec<ScreenRect>) };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: Read-only `GetMonitorInfoW` query on the enumerated `hmonitor`.
            if unsafe { GetMonitorInfoW(hmonitor, &mut info).as_bool() } {
                let w = info.rcWork;
                if w.right > w.left && w.bottom > w.top {
                    out.push((w.left, w.top, w.right, w.bottom));
                }
            }
            BOOL(1)
        }

        let mut areas: Vec<ScreenRect> = Vec::new();
        // SAFETY: `enum_monitors_cb` runs synchronously while `areas` stays pinned on stack.
        let _ = unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(enum_monitors_cb),
                LPARAM(&mut areas as *mut Vec<ScreenRect> as isize),
            )
        };
        areas
    }
}

#[cfg(target_os = "windows")]
impl DisplayBackend for WinDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
        win_impl::cursor_screen_pos()
    }

    fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
        win_impl::main_window_monitor_work_area()
    }

    fn monitor_work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
        win_impl::monitor_work_area_at(phys_x, phys_y)
    }

    fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
        win_impl::all_monitor_work_areas()
    }
}

#[cfg(not(target_os = "windows"))]
impl DisplayBackend for WinDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<ScreenPoint> {
        None
    }

    fn main_window_monitor_work_area(&self) -> Option<ScreenRect> {
        None
    }

    fn monitor_work_area_at(&self, _phys_x: i32, _phys_y: i32) -> Option<ScreenRect> {
        None
    }

    fn all_monitor_work_areas(&self) -> Vec<ScreenRect> {
        Vec::new()
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn monitor_work_areas_and_point_lookup_agree_on_live_desktop() {
        let backend = WinDisplayBackend::new();
        let areas = backend.all_monitor_work_areas();
        assert!(!areas.is_empty());
        for &(l, t, r, b) in &areas {
            assert!(r > l);
            assert!(b > t);
            let cx = l + (r - l) / 2;
            let cy = t + (b - t) / 2;
            assert_eq!(backend.monitor_work_area_at(cx, cy), Some((l, t, r, b)));
        }
    }
}
