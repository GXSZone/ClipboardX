//! Windows HoverPreview, TrayMenu, and PinSticker popup positioning helpers (`PL-02`).

#[cfg(windows)]
mod imp {
    use cbx_model::PhysicalPoint;
    use cbx_plat_window_focus::HoverPopupPlacement;
    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, HWND_TOPMOST, IsWindow, SW_HIDE, SW_SHOWNOACTIVATE,
        SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos, ShowWindow,
    };

    fn live(raw: usize) -> Option<HWND> {
        if raw == 0 {
            return None;
        }
        let h = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Read-only Win32 live-window validation.
        unsafe { IsWindow(Some(h)).as_bool().then_some(h) }
    }

    pub fn configure_topmost_noactivate(raw: usize) {
        let Some(hwnd) = live(raw) else {
            return;
        };
        // SAFETY: Validated owned HWND; sets topmost without stealing focus.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }

    pub fn configure_tray_popup(
        raw: usize,
        anchor: PhysicalPoint,
        visual_w: i32,
        visual_h: i32,
        shadow_margin: i32,
    ) {
        let Some(hwnd) = live(raw) else {
            return;
        };
        let m = shadow_margin.max(0);
        let x = anchor.x - visual_w - m;
        let y = (anchor.y - visual_h - m).max(0);
        // SAFETY: Positions owned transient tray menu beside tray anchor.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                visual_w + 2 * m,
                visual_h + 2 * m,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    pub fn position_hover_popup(raw: usize, p: HoverPopupPlacement) -> bool {
        let Some(hwnd) = live(raw) else {
            return false;
        };
        let place_left = p.main_rect.x >= p.popup_width + p.gap;
        let vis_x = if place_left {
            p.main_rect.x - p.gap - p.popup_width
        } else {
            p.main_rect.x + p.main_rect.width + p.gap
        };
        let m = p.shadow_margin.max(0);
        // SAFETY: Non-activating move/show of owned hover preview popup.
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                vis_x - m,
                p.row_top_y - m,
                p.popup_width + 2 * m,
                p.popup_height + 2 * m,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        place_left
    }

    pub fn hide_window(raw: usize) {
        if let Some(hwnd) = live(raw) {
            // SAFETY: Hides owned popup window without destroying it.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub fn activate_window(raw: usize) {
        if let Some(hwnd) = live(raw) {
            // SAFETY: Activates owned window when process is already foreground.
            unsafe {
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn is_cursor_over_hwnd(raw: usize) -> Option<bool> {
        let hwnd = live(raw)?;
        let mut pt = POINT::default();
        let mut r = RECT::default();
        // SAFETY: Read-only Win32 cursor & window bounds hit test.
        unsafe {
            GetCursorPos(&mut pt).ok()?;
            GetWindowRect(hwnd, &mut r).ok()?;
        }
        Some(pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom)
    }
}

#[cfg(not(windows))]
mod imp {
    use cbx_model::PhysicalPoint;
    use cbx_plat_window_focus::HoverPopupPlacement;

    pub fn configure_topmost_noactivate(_: usize) {}
    pub fn configure_tray_popup(_: usize, _: PhysicalPoint, _: i32, _: i32, _: i32) {}
    pub fn position_hover_popup(_: usize, _: HoverPopupPlacement) -> bool {
        false
    }
    pub fn hide_window(_: usize) {}
    pub fn activate_window(_: usize) {}
    pub fn is_cursor_over_hwnd(_: usize) -> Option<bool> {
        None
    }
}

pub use imp::*;
