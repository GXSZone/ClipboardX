#![allow(unsafe_code)]

//! Windows L2 micro-crate (`PL-03`): multi-monitor HiDPI work areas, cursor queries,
//! and cached fullscreen-application detection via `SHQueryUserNotificationState`.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::{DisplayBackend, MonitorWorkArea};

const FULLSCREEN_CACHE_TTL_MS: u64 = 120;

/// Windows display topology backend (zero lateral dependency on other OS micro-crates).
#[derive(Debug, Default)]
pub struct WinDisplayBackend {
    last_fs_probe_ms: AtomicU64,
    last_fs_value: AtomicBool,
}

impl WinDisplayBackend {
    pub const fn new() -> Self {
        Self {
            last_fs_probe_ms: AtomicU64::new(0),
            last_fs_value: AtomicBool::new(false),
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(windows)]
mod imp {
    use cbx_model::{PhysicalPoint, PhysicalRect};
    use cbx_plat_display::MonitorWorkArea;
    use windows::Win32::Foundation::{LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MonitorFromPoint, MonitorFromWindow,
    };
    use windows::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        SHQueryUserNotificationState,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};
    use windows::core::BOOL;

    const MONITORINFOF_PRIMARY_BIT: u32 = 1;

    fn rect_from_win(r: RECT) -> PhysicalRect {
        PhysicalRect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    pub fn cursor_screen_pos() -> Option<PhysicalPoint> {
        let mut pt = POINT::default();
        // SAFETY: `GetCursorPos` writes cursor coordinates into a stack `POINT`.
        if unsafe { GetCursorPos(&mut pt).is_ok() } {
            Some(PhysicalPoint { x: pt.x, y: pt.y })
        } else {
            None
        }
    }

    pub fn work_area_at(phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
        let pt = POINT {
            x: phys_x,
            y: phys_y,
        };
        // SAFETY: Read-only Win32 monitor query for the requested physical point.
        unsafe {
            let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                Some(rect_from_win(info.rcWork))
            } else {
                None
            }
        }
    }

    pub fn main_window_work_area() -> Option<PhysicalRect> {
        // SAFETY: Read-only Win32 foreground window & monitor query.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return cursor_screen_pos().and_then(|p| work_area_at(p.x, p.y));
            }
            let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                Some(rect_from_win(info.rcWork))
            } else {
                None
            }
        }
    }

    pub fn all_monitor_work_areas() -> Vec<MonitorWorkArea> {
        unsafe extern "system" fn enum_cb(
            hmonitor: HMONITOR,
            _hdc: HDC,
            _rect: *mut RECT,
            lparam: LPARAM,
        ) -> BOOL {
            // SAFETY: `lparam` points to the stack-pinned `Vec` alive for `EnumDisplayMonitors`.
            let out = unsafe { &mut *(lparam.0 as *mut Vec<MonitorWorkArea>) };
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            // SAFETY: Read-only `GetMonitorInfoW` query on enumerated `hmonitor`.
            if unsafe { GetMonitorInfoW(hmonitor, &mut info).as_bool() } {
                let rect = rect_from_win(info.rcWork);
                if rect.width > 0 && rect.height > 0 {
                    out.push(MonitorWorkArea {
                        rect,
                        scale_factor: 1.0,
                        is_primary: (info.dwFlags & MONITORINFOF_PRIMARY_BIT) != 0,
                    });
                }
            }
            BOOL(1)
        }

        let mut areas = Vec::new();
        // SAFETY: `enum_cb` executes synchronously while `areas` stays pinned on stack.
        let _ = unsafe {
            EnumDisplayMonitors(
                None,
                None,
                Some(enum_cb),
                LPARAM(&mut areas as *mut Vec<MonitorWorkArea> as isize),
            )
        };
        areas
    }

    pub fn probe_fullscreen() -> bool {
        // SAFETY: Read-only Windows Shell fullscreen notification query.
        let Ok(state) = (unsafe { SHQueryUserNotificationState() }) else {
            return false;
        };
        state == QUNS_BUSY
            || state == QUNS_RUNNING_D3D_FULL_SCREEN
            || state == QUNS_PRESENTATION_MODE
    }
}

#[cfg(not(windows))]
mod imp {
    use cbx_model::{PhysicalPoint, PhysicalRect};
    use cbx_plat_display::MonitorWorkArea;

    pub fn cursor_screen_pos() -> Option<PhysicalPoint> {
        None
    }
    pub fn work_area_at(_x: i32, _y: i32) -> Option<PhysicalRect> {
        None
    }
    pub fn main_window_work_area() -> Option<PhysicalRect> {
        None
    }
    pub fn all_monitor_work_areas() -> Vec<MonitorWorkArea> {
        Vec::new()
    }
    pub fn probe_fullscreen() -> bool {
        false
    }
}

impl DisplayBackend for WinDisplayBackend {
    fn cursor_screen_pos(&self) -> Option<PhysicalPoint> {
        imp::cursor_screen_pos()
    }

    fn main_window_work_area(&self) -> Option<PhysicalRect> {
        imp::main_window_work_area()
    }

    fn cursor_monitor_work_area(&self) -> Option<PhysicalRect> {
        let pt = self.cursor_screen_pos()?;
        self.work_area_at(pt.x, pt.y)
    }

    fn work_area_at(&self, phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
        imp::work_area_at(phys_x, phys_y)
    }

    fn all_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        imp::all_monitor_work_areas()
    }

    fn is_fullscreen_app_active(&self) -> bool {
        let now = now_epoch_ms();
        let last = self.last_fs_probe_ms.load(Ordering::Relaxed);
        if now.saturating_sub(last) < FULLSCREEN_CACHE_TTL_MS && last != 0 {
            return self.last_fs_value.load(Ordering::Relaxed);
        }
        let val = imp::probe_fullscreen();
        self.last_fs_value.store(val, Ordering::Relaxed);
        self.last_fs_probe_ms.store(now, Ordering::Relaxed);
        val
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn enumerates_live_monitors_with_consistent_point_lookup() {
        let backend = WinDisplayBackend::new();
        let areas = backend.all_monitor_work_areas();
        assert!(!areas.is_empty());
        for m in &areas {
            assert!(m.rect.width > 0 && m.rect.height > 0);
            let cx = m.rect.x + m.rect.width / 2;
            let cy = m.rect.y + m.rect.height / 2;
            assert_eq!(backend.work_area_at(cx, cy), Some(m.rect));
        }
    }
}
