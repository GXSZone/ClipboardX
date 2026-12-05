//! Win32 borderless frame, DWM corner, capture affinity & geometry operations (`PL-01`).

#[cfg(windows)]
mod imp {
    use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
    use cbx_plat_window_frame::{WindowResizeEdge, clamp_rect_to_work_area};
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWMWA_CLOAK, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmFlush, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, UpdateWindow,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST, IsWindow, PostMessageW,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowDisplayAffinity, SetWindowPos,
        WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_NCLBUTTONDOWN, WM_SYSCOMMAND,
    };

    const HTCAPTION: usize = 2;
    const SC_SIZE_BASE: usize = 0xF000;

    fn to_hwnd(raw: usize) -> Option<HWND> {
        if raw == 0 {
            return None;
        }
        let h = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Read-only Win32 validation ensuring the handle is still a live window.
        unsafe { IsWindow(Some(h)).as_bool().then_some(h) }
    }

    pub fn capture_active_hwnd() -> Option<NativeWindowHandle> {
        // SAFETY: Read-only Win32 query for current foreground HWND.
        let h = unsafe { GetForegroundWindow() };
        NativeWindowHandle::new(h.0 as usize)
    }

    pub fn configure_rounded_frame(raw: usize, phys_corner_radius: i32) {
        let Some(hwnd) = to_hwnd(raw) else {
            return;
        };
        if phys_corner_radius > 0 {
            let pref = DWMWCP_ROUND;
            // SAFETY: Valid `DWM_WINDOW_CORNER_PREFERENCE` pointer & size for live `hwnd`.
            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &pref as *const _ as *const core::ffi::c_void,
                    std::mem::size_of_val(&pref) as u32,
                );
            }
        }
    }

    pub fn set_topmost(raw: usize, topmost: bool) {
        let Some(hwnd) = to_hwnd(raw) else {
            return;
        };
        let insert_after = if topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // SAFETY: `hwnd` validated by `IsWindow`; `SWP_NOACTIVATE` avoids stealing focus.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn set_capture_protection(raw: usize, enabled: bool) -> bool {
        let Some(hwnd) = to_hwnd(raw) else {
            return false;
        };
        let affinity = if enabled {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: `hwnd` validated by `IsWindow`; sets DWM screen-capture exclusion flag.
        unsafe { SetWindowDisplayAffinity(hwnd, affinity).is_ok() }
    }

    pub fn begin_native_drag(raw: usize) {
        let Some(hwnd) = to_hwnd(raw) else {
            return;
        };
        // SAFETY: Releases capture and posts standard non-client caption drag message.
        unsafe {
            let _ = ReleaseCapture();
            let _ = PostMessageW(Some(hwnd), WM_NCLBUTTONDOWN, WPARAM(HTCAPTION), LPARAM(0));
        }
    }

    pub fn begin_native_resize(raw: usize, edge: WindowResizeEdge) {
        let Some(hwnd) = to_hwnd(raw) else {
            return;
        };
        let offset = match edge {
            WindowResizeEdge::West => 1,
            WindowResizeEdge::East => 2,
            WindowResizeEdge::North => 3,
            WindowResizeEdge::NorthWest => 4,
            WindowResizeEdge::NorthEast => 5,
            WindowResizeEdge::South => 6,
            WindowResizeEdge::SouthWest => 7,
            WindowResizeEdge::SouthEast => 8,
        };
        // SAFETY: Releases mouse capture and triggers standard Win32 edge resize loop.
        unsafe {
            let _ = ReleaseCapture();
            let _ = PostMessageW(
                Some(hwnd),
                WM_SYSCOMMAND,
                WPARAM(SC_SIZE_BASE + offset),
                LPARAM(0),
            );
        }
    }

    pub fn visual_rect(raw: usize, margin: i32) -> Option<PhysicalRect> {
        let hwnd = to_hwnd(raw)?;
        let mut r = RECT::default();
        // SAFETY: `hwnd` validated; writes outer window rect into stack `RECT`.
        if unsafe { GetWindowRect(hwnd, &mut r).is_err() } {
            return None;
        }
        let m = margin.max(0);
        Some(PhysicalRect::new(
            r.left + m,
            r.top + m,
            (r.right - r.left - 2 * m).max(1),
            (r.bottom - r.top - 2 * m).max(1),
        ))
    }

    pub fn move_visual_to(raw: usize, x: i32, y: i32, margin: i32) -> bool {
        let Some(hwnd) = to_hwnd(raw) else {
            return false;
        };
        let m = margin.max(0);
        // SAFETY: Moves validated window without changing size or stealing focus.
        unsafe { SetWindowPos(hwnd, None, x - m, y - m, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE).is_ok() }
    }

    pub fn apply_visual_bounds(
        raw: usize,
        rect: PhysicalRect,
        margin: i32,
        topmost: Option<bool>,
    ) -> bool {
        let Some(hwnd) = to_hwnd(raw) else {
            return false;
        };
        let m = margin.max(0);
        let z = topmost.map(|t| if t { HWND_TOPMOST } else { HWND_NOTOPMOST });
        // SAFETY: Applies exact outer bounds without activating or stealing focus.
        unsafe {
            SetWindowPos(
                hwnd,
                z,
                rect.x - m,
                rect.y - m,
                rect.width + 2 * m,
                rect.height + 2 * m,
                SWP_NOACTIVATE,
            )
            .is_ok()
        }
    }

    pub fn resize_clamped(
        raw: usize,
        width: i32,
        height: i32,
        preferred_origin: Option<PhysicalPoint>,
        edge_margin: i32,
        shadow_margin: i32,
    ) -> Option<PhysicalPoint> {
        let hwnd = to_hwnd(raw)?;
        let current = visual_rect(raw, shadow_margin)?;
        let origin = preferred_origin.unwrap_or(PhysicalPoint {
            x: current.x,
            y: current.y,
        });
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: Read-only monitor work-area query for validated `hwnd`.
        let work = unsafe {
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if GetMonitorInfoW(mon, &mut info).as_bool() {
                let w = info.rcWork;
                PhysicalRect::new(w.left, w.top, w.right - w.left, w.bottom - w.top)
            } else {
                PhysicalRect::new(0, 0, 1920, 1080)
            }
        };
        let clamped = clamp_rect_to_work_area(
            PhysicalRect::new(origin.x, origin.y, width, height),
            work,
            edge_margin,
        );
        let target = PhysicalRect::new(clamped.x, clamped.y, width, height);
        apply_visual_bounds(raw, target, shadow_margin, None).then_some(clamped)
    }

    pub fn set_dwm_cloak(raw: usize, cloaked: bool) -> bool {
        let Some(hwnd) = to_hwnd(raw) else {
            return false;
        };
        let val: i32 = i32::from(cloaked);
        // SAFETY: Valid `BOOL` pointer and size for `DWMWA_CLOAK` on live `hwnd`.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_CLOAK,
                &val as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            )
            .is_ok()
        }
    }

    pub fn flush_paint(raw: usize) {
        if let Some(hwnd) = to_hwnd(raw) {
            // SAFETY: Triggers immediate synchronous WM_PAINT if update region is non-empty.
            unsafe {
                let _ = UpdateWindow(hwnd);
            }
        }
    }

    pub fn dwm_flush() {
        // SAFETY: Blocks until next DWM compositor VSync latch.
        unsafe {
            let _ = DwmFlush();
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
    use cbx_plat_window_frame::WindowResizeEdge;

    pub fn capture_active_hwnd() -> Option<NativeWindowHandle> {
        None
    }
    pub fn configure_rounded_frame(_: usize, _: i32) {}
    pub fn set_topmost(_: usize, _: bool) {}
    pub fn set_capture_protection(_: usize, _: bool) -> bool {
        false
    }
    pub fn begin_native_drag(_: usize) {}
    pub fn begin_native_resize(_: usize, _: WindowResizeEdge) {}
    pub fn visual_rect(_: usize, _: i32) -> Option<PhysicalRect> {
        None
    }
    pub fn move_visual_to(_: usize, _: i32, _: i32, _: i32) -> bool {
        false
    }
    pub fn apply_visual_bounds(_: usize, _: PhysicalRect, _: i32, _: Option<bool>) -> bool {
        false
    }
    pub fn resize_clamped(
        _: usize,
        _: i32,
        _: i32,
        _: Option<PhysicalPoint>,
        _: i32,
        _: i32,
    ) -> Option<PhysicalPoint> {
        None
    }
    pub fn set_dwm_cloak(_: usize, _: bool) -> bool {
        false
    }
    pub fn flush_paint(_: usize) {}
    pub fn dwm_flush() {}
}

pub use imp::*;
