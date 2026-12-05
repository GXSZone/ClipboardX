//! Win32 borderless frame, DWM suppression, subclassed hit-test/min-max tracking, and geometry operations.

#[cfg(windows)]
mod imp {
    use std::sync::atomic::{AtomicI32, AtomicIsize, AtomicUsize, Ordering};

    use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
    use cbx_plat_window_frame::{WindowResizeBounds, WindowResizeEdge, clamp_rect_to_work_area};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWM_WINDOW_CORNER_PREFERENCE, DWMNCRENDERINGPOLICY, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR,
        DWMWA_CLOAK, DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DwmFlush, DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, UpdateWindow,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GWLP_WNDPROC, GetForegroundWindow, GetWindowRect,
        HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IMAGE_ICON, IsWindow,
        LR_DEFAULTSIZE, LR_SHARED, LoadImageW, MINMAXINFO, PostMessageW, SWP_NOACTIVATE,
        SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SendMessageW,
        SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, WDA_EXCLUDEFROMCAPTURE,
        WDA_NONE, WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_NCHITTEST, WM_NCLBUTTONDOWN,
        WM_SETICON, WM_SYSCOMMAND, WNDPROC,
    };
    use windows::core::PCWSTR;

    const HTCAPTION: usize = 2;
    const SC_SIZE_BASE: usize = 0xF000;
    const DWM_COLOR_NONE: u32 = 0xFFFF_FFFE;

    static SUBCLASSED_HWND: AtomicUsize = AtomicUsize::new(0);
    static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
    static SHADOW_MARGIN_PHYS: AtomicI32 = AtomicI32::new(0);
    static CORNER_RADIUS_PHYS: AtomicI32 = AtomicI32::new(0);
    static MIN_TRACK_W: AtomicI32 = AtomicI32::new(32);
    static MIN_TRACK_H: AtomicI32 = AtomicI32::new(32);
    static MAX_TRACK_W: AtomicI32 = AtomicI32::new(0);
    static MAX_TRACK_H: AtomicI32 = AtomicI32::new(0);

    fn to_hwnd(raw: usize) -> Option<HWND> {
        if raw == 0 {
            return None;
        }
        let h = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Read-only Win32 validation ensuring the handle is still a live window.
        unsafe { IsWindow(Some(h)).as_bool().then_some(h) }
    }

    /// Tests whether `(sx, sy)` falls inside the visual rounded rectangle (excluding outer shadow padding).
    fn point_inside_visual_rounded_rect(rect: &RECT, sx: i32, sy: i32) -> bool {
        let m = SHADOW_MARGIN_PHYS.load(Ordering::Acquire).max(0);
        let left = rect.left + m;
        let top = rect.top + m;
        let right = rect.right - m;
        let bottom = rect.bottom - m;
        if sx < left || sx >= right || sy < top || sy >= bottom {
            return false;
        }
        let r = CORNER_RADIUS_PHYS
            .load(Ordering::Acquire)
            .max(0)
            .min((right - left) / 2)
            .min((bottom - top) / 2);
        if r <= 0 {
            return true;
        }
        let dx = if sx < left + r {
            left + r - sx
        } else if sx >= right - r {
            sx - (right - r) + 1
        } else {
            0
        };
        let dy = if sy < top + r {
            top + r - sy
        } else if sy >= bottom - r {
            sy - (bottom - r) + 1
        } else {
            0
        };
        if dx == 0 || dy == 0 {
            return true;
        }
        i64::from(dx) * i64::from(dx) + i64::from(dy) * i64::from(dy) <= i64::from(r) * i64::from(r)
    }

    unsafe extern "system" fn shadow_passthrough_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if msg == WM_EXITSIZEMOVE {
            MIN_TRACK_W.store(32, Ordering::Release);
            MIN_TRACK_H.store(32, Ordering::Release);
            MAX_TRACK_W.store(0, Ordering::Release);
            MAX_TRACK_H.store(0, Ordering::Release);
        }
        if msg == WM_GETMINMAXINFO && lparam.0 != 0 {
            // SAFETY: Win32 guarantees `lparam` points to a valid mutable `MINMAXINFO` during `WM_GETMINMAXINFO`.
            let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
            mmi.ptMinTrackSize.x = MIN_TRACK_W.load(Ordering::Acquire).max(32);
            mmi.ptMinTrackSize.y = MIN_TRACK_H.load(Ordering::Acquire).max(32);
            let max_w = MAX_TRACK_W.load(Ordering::Acquire);
            let max_h = MAX_TRACK_H.load(Ordering::Acquire);
            if max_w > 0 {
                mmi.ptMaxTrackSize.x = max_w.max(mmi.ptMinTrackSize.x);
            }
            if max_h > 0 {
                mmi.ptMaxTrackSize.y = max_h.max(mmi.ptMinTrackSize.y);
            }
            return LRESULT(0);
        }
        if msg == WM_NCHITTEST {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rect = RECT::default();
            // SAFETY: Read-only Win32 query on the live subclassed `hwnd`.
            if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() }
                && !point_inside_visual_rounded_rect(&rect, sx, sy)
            {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        let orig_ptr = ORIG_WNDPROC.load(Ordering::Acquire);
        if orig_ptr != 0 {
            // SAFETY: `orig_ptr` was returned by `SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ...)` for this HWND.
            unsafe {
                let orig: WNDPROC = std::mem::transmute(orig_ptr);
                CallWindowProcW(orig, hwnd, msg, wparam, lparam)
            }
        } else {
            // SAFETY: Standard fallback to default Win32 window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }

    pub fn capture_active_hwnd() -> Option<NativeWindowHandle> {
        // SAFETY: Read-only Win32 query for current foreground HWND.
        let h = unsafe { GetForegroundWindow() };
        NativeWindowHandle::new(h.0 as usize)
    }

    pub fn set_resize_bounds(bounds: WindowResizeBounds, shadow_margin: i32) {
        let pad = shadow_margin.max(0) * 2;
        MIN_TRACK_W.store((bounds.min_width + pad).max(32), Ordering::Release);
        MIN_TRACK_H.store((bounds.min_height + pad).max(32), Ordering::Release);
        MAX_TRACK_W.store(
            if bounds.max_width > 0 {
                bounds.max_width + pad
            } else {
                0
            },
            Ordering::Release,
        );
        MAX_TRACK_H.store(
            if bounds.max_height > 0 {
                bounds.max_height + pad
            } else {
                0
            },
            Ordering::Release,
        );
    }

    /// Suppresses Win11 DWM non-client shadow/border/system rounding so custom GPUI shadows fade to
    /// pure zero-alpha, binds the embedded executable icon, and chains `shadow_passthrough_wndproc`
    /// once per HWND.
    pub fn configure_rounded_frame(raw: usize, phys_shadow_margin: i32, phys_corner_radius: i32) {
        SHADOW_MARGIN_PHYS.store(phys_shadow_margin.max(0), Ordering::Release);
        CORNER_RADIUS_PHYS.store(phys_corner_radius.max(0), Ordering::Release);
        let Some(hwnd) = to_hwnd(raw) else {
            return;
        };
        let nc_policy: DWMNCRENDERINGPOLICY = DWMNCRP_DISABLED;
        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
        // SAFETY: Valid pointers and byte sizes for DWM window attributes on validated `hwnd`.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_NCRENDERING_POLICY,
                (&nc_policy as *const DWMNCRENDERINGPOLICY).cast(),
                std::mem::size_of::<DWMNCRENDERINGPOLICY>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner_pref as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                (&DWM_COLOR_NONE as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
        }

        if SUBCLASSED_HWND.load(Ordering::Acquire) != raw {
            let proc_addr = shadow_passthrough_wndproc as *const () as usize as isize;
            // SAFETY: Subclasses validated live `hwnd` owned by this process and binds its embedded icon resource.
            unsafe {
                let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, proc_addr);
                if prev != 0 && prev != proc_addr {
                    ORIG_WNDPROC.store(prev, Ordering::Release);
                    SUBCLASSED_HWND.store(raw, Ordering::Release);
                }
                if let Ok(hmod) = GetModuleHandleW(None)
                    && let Ok(hicon) = LoadImageW(
                        Some(hmod.into()),
                        PCWSTR(std::ptr::without_provenance::<u16>(1)),
                        IMAGE_ICON,
                        0,
                        0,
                        LR_DEFAULTSIZE | LR_SHARED,
                    )
                {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(ICON_BIG as usize)),
                        Some(LPARAM(hicon.0 as isize)),
                    );
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(ICON_SMALL as usize)),
                        Some(LPARAM(hicon.0 as isize)),
                    );
                }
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
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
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
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                x - m,
                y - m,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
            .is_ok()
        }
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
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS,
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
    use cbx_plat_window_frame::{WindowResizeBounds, WindowResizeEdge};

    pub fn capture_active_hwnd() -> Option<NativeWindowHandle> {
        None
    }
    pub fn set_resize_bounds(_: WindowResizeBounds, _: i32) {}
    pub fn configure_rounded_frame(_: usize, _: i32, _: i32) {}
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
