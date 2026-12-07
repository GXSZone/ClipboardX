//! Hover preview popup, custom tray popup positioning, `WM_NCHITTEST` card pass-through,
//! and rounded-box cursor hit-testing coordinated through shared `cbx-model` registries.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

use cbx_model::{
    BASE_DPI, HoverPopupPlacement, RoundedBox, ScreenRect, WindowRole,
    compute_transient_popup_origin, global_subclass_chain_table, global_window_chrome,
    global_window_roles,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMNCRENDERINGPOLICY, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR,
    DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallWindowProcW, DefWindowProcW, EnumWindows, GWL_EXSTYLE, GWLP_WNDPROC,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST, IsWindow, IsWindowVisible, SW_HIDE,
    SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    SWP_SHOWWINDOW, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    WM_ERASEBKGND, WM_NCDESTROY, WM_NCHITTEST, WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PCSTR, PCWSTR};

use crate::foreground::{ThreadInputAttachGuard, is_own_process_foreground};

static CONFIGURED_PREVIEW_HWND: AtomicUsize = AtomicUsize::new(0);
static PREVIEW_CARD_REL_L: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_REL_T: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_REL_R: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_REL_B: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_RADIUS_PHYS: AtomicI32 = AtomicI32::new(10);

fn query_window_dpi(hwnd: HWND) -> u32 {
    type GetDpiForWindowFn = unsafe extern "system" fn(HWND) -> u32;
    static GET_DPI_FOR_WINDOW: OnceLock<Option<GetDpiForWindowFn>> = OnceLock::new();

    let func = *GET_DPI_FOR_WINDOW.get_or_init(|| {
        const USER32_UTF16: &[u16] = &[
            b'u' as u16,
            b's' as u16,
            b'e' as u16,
            b'r' as u16,
            b'3' as u16,
            b'2' as u16,
            b'.' as u16,
            b'd' as u16,
            b'l' as u16,
            b'l' as u16,
            0,
        ];
        // SAFETY: `user32.dll` is always loaded in GUI processes; `GetDpiForWindow` matches the
        // documented `UINT WINAPI GetDpiForWindow(HWND)` signature on Windows 10 1607+.
        unsafe {
            let module = GetModuleHandleW(PCWSTR(USER32_UTF16.as_ptr())).ok()?;
            let proc = GetProcAddress(module, PCSTR(c"GetDpiForWindow".as_ptr().cast()))?;
            Some(std::mem::transmute::<
                unsafe extern "system" fn() -> isize,
                GetDpiForWindowFn,
            >(proc))
        }
    });

    match func {
        Some(f) => {
            // SAFETY: `f` is `user32!GetDpiForWindow`; Win32 returns 0 for invalid handles.
            let dpi = unsafe { f(hwnd) };
            if dpi == 0 { BASE_DPI } else { dpi }
        }
        None => BASE_DPI,
    }
}

fn is_hwnd_live(raw: usize) -> bool {
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` is a read-only Win32 liveness check.
    unsafe { IsWindow(Some(hwnd)).as_bool() }
}

pub(crate) fn is_layered_window(hwnd: HWND) -> bool {
    // SAFETY: `GetWindowLongPtrW` is a read-only extended style query on `hwnd`.
    unsafe { (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED.0 as isize) != 0 }
}

pub(crate) fn is_substantial_visible_hwnd(hwnd: HWND) -> Option<i64> {
    // SAFETY: `IsWindow`, `IsWindowVisible`, and `GetWindowRect` are read-only Win32 queries.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let w = rect.right - rect.left;
        let h = rect.bottom - rect.top;
        if w >= 30 && h >= 30 {
            Some(i64::from(w) * i64::from(h))
        } else {
            None
        }
    }
}

fn non_client_size_delta(hwnd: HWND) -> (i32, i32) {
    let mut wr = RECT::default();
    let mut cr = RECT::default();
    // SAFETY: `hwnd` was validated by `IsWindow`; both queries populate stack `RECT`s.
    if unsafe { GetWindowRect(hwnd, &mut wr).is_ok() && GetClientRect(hwnd, &mut cr).is_ok() } {
        let win_w = (wr.right - wr.left).max(0);
        let win_h = (wr.bottom - wr.top).max(0);
        let cli_w = (cr.right - cr.left).max(0);
        let cli_h = (cr.bottom - cr.top).max(0);
        ((win_w - cli_w).max(0), (win_h - cli_h).max(0))
    } else {
        (0, 0)
    }
}

fn resolve_registered_main_hwnd() -> Option<HWND> {
    let roles = global_window_roles();
    let raw = roles.get(WindowRole::Main);
    if raw == 0 {
        return None;
    }
    if is_hwnd_live(raw) {
        Some(HWND(raw as *mut core::ffi::c_void))
    } else {
        roles.unregister(WindowRole::Main);
        None
    }
}

fn main_window_visual_rect() -> Option<ScreenRect> {
    let hwnd = resolve_registered_main_hwnd()?;
    let dpi = query_window_dpi(hwnd);
    let shadow_pad = global_window_chrome().main_shadow_margin_phys(dpi);
    let (nc_w, nc_h) = non_client_size_delta(hwnd);
    let mut rect = RECT::default();
    // SAFETY: `hwnd` was validated by `IsWindow`; `GetWindowRect` populates `rect`.
    if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
        Some((
            rect.left + shadow_pad,
            rect.top + shadow_pad,
            rect.right - shadow_pad - nc_w,
            rect.bottom - shadow_pad - nc_h,
        ))
    } else {
        None
    }
}

fn monitor_work_area_at_point(phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
    let pt = POINT {
        x: phys_x,
        y: phys_y,
    };
    // SAFETY: Read-only Win32 monitor lookup for `(phys_x, phys_y)`.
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

/// Disables OS DWM non-client shadow, system rounding, and 1px rectangular border.
///
/// # Safety
/// `hwnd` must be a live Win32 window handle belonging to the current process.
unsafe fn suppress_dwm_frame_and_shadow(hwnd: HWND) {
    const DWM_COLOR_NONE: u32 = 0xFFFF_FFFE;
    let nc_policy: DWMNCRENDERINGPOLICY = DWMNCRP_DISABLED;
    // SAFETY: Caller guarantees `hwnd` is live; stack attribute pointers match byte sizes.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&nc_policy as *const DWMNCRENDERINGPOLICY).cast(),
            std::mem::size_of::<DWMNCRENDERINGPOLICY>() as u32,
        );
        let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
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
}

/// Installs `wrapper_proc` on `hwnd` at most once using the shared [`SubclassChainTable`].
///
/// # Safety
/// `hwnd` must be a live Win32 window handle belonging to the current process, and `wrapper_proc`
/// must be a valid `WNDPROC` function address.
unsafe fn install_wndproc_subclass(hwnd: HWND, wrapper_proc: isize) {
    let hwnd_raw = hwnd.0 as usize;
    let table = global_subclass_chain_table();
    table.register_wrapper_proc(wrapper_proc);
    // SAFETY: Caller guarantees `hwnd` is live; `GetWindowLongPtrW` is a read-only query.
    let current_proc = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
    if !table.try_begin_install(hwnd_raw, current_proc, wrapper_proc) {
        return;
    }
    // SAFETY: Caller guarantees `hwnd` is live and `wrapper_proc` is a valid `WNDPROC`.
    let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, wrapper_proc) };
    table.finalize_install(hwnd_raw, prev, current_proc);
}

/// Forwards a message to the original toolkit `WNDPROC` and retires the entry after `WM_NCDESTROY`.
///
/// # Safety
/// Must only be invoked from a Win32 `WNDPROC` callback for `hwnd`.
unsafe fn forward_to_original_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hwnd_raw = hwnd.0 as usize;
    let table = global_subclass_chain_table();
    let result = if let Some(orig_ptr) = table.lookup(hwnd_raw) {
        // SAFETY: `orig_ptr` was captured from `GWLP_WNDPROC` for this exact `hwnd` and remains
        // valid through the completion of `WM_NCDESTROY`.
        unsafe {
            let orig: WNDPROC = std::mem::transmute(orig_ptr);
            CallWindowProcW(orig, hwnd, msg, wparam, lparam)
        }
    } else {
        // SAFETY: Standard Win32 fallback when no subclass entry is active for `hwnd`.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    };
    if msg == WM_NCDESTROY {
        let _ = table.take_on_ncdestroy(hwnd_raw);
    }
    result
}

fn resolve_or_register_role_popup_hwnd(target_role: WindowRole) -> Option<HWND> {
    let roles = global_window_roles();
    let cached = roles.get(target_role);
    if cached != 0 {
        if !roles.is_reserved_for_other_role(cached, target_role) && is_hwnd_live(cached) {
            return Some(HWND(cached as *mut core::ffi::c_void));
        }
        roles.unregister(target_role);
    }

    let self_pid = std::process::id();

    // SAFETY: Checks active/foreground window first, then falls back to `EnumWindows`,
    // consulting `roles.is_reserved_for_other_role` so no other role is matched.
    unsafe {
        let mut candidate = GetActiveWindow();
        if candidate.0.is_null() && target_role == WindowRole::TrayMenu {
            candidate = GetForegroundWindow();
        }
        if !candidate.0.is_null() {
            let raw = candidate.0 as usize;
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(candidate, Some(&mut pid));
            let size_ok = target_role == WindowRole::TrayMenu
                || is_substantial_visible_hwnd(candidate).is_some();
            if pid == self_pid
                && !is_layered_window(candidate)
                && !roles.is_reserved_for_other_role(raw, target_role)
                && size_ok
            {
                roles.register(target_role, raw);
                return Some(candidate);
            }
        }

        struct PopupFinder {
            self_pid: u32,
            target_role: WindowRole,
            found: usize,
        }
        unsafe extern "system" fn enum_popup(h: HWND, lp: LPARAM) -> BOOL {
            // SAFETY: `lp` points to stack-pinned `PopupFinder` during `EnumWindows`.
            let f = unsafe { &mut *(lp.0 as *mut PopupFinder) };
            let raw = h.0 as usize;
            if global_window_roles().is_reserved_for_other_role(raw, f.target_role) {
                return BOOL(1);
            }
            let mut pid: u32 = 0;
            // SAFETY: `pid` is a valid stack mutable u32.
            unsafe {
                GetWindowThreadProcessId(h, Some(&mut pid));
            }
            if pid == f.self_pid
                && !is_layered_window(h)
                && is_substantial_visible_hwnd(h).is_some()
            {
                f.found = raw;
                return BOOL(0);
            }
            BOOL(1)
        }
        let mut finder = PopupFinder {
            self_pid,
            target_role,
            found: 0,
        };
        let _ = EnumWindows(
            Some(enum_popup),
            LPARAM(&mut finder as *mut PopupFinder as isize),
        );
        if finder.found != 0 {
            roles.register(target_role, finder.found);
            Some(HWND(finder.found as *mut core::ffi::c_void))
        } else {
            None
        }
    }
}

pub(crate) fn register_tray_popup_window() {
    let _ = resolve_or_register_role_popup_hwnd(WindowRole::TrayMenu);
}

pub(crate) fn reset_tray_popup_window() {
    global_window_roles().unregister(WindowRole::TrayMenu);
    global_window_chrome().set_tray_shadow_margin_phys(0);
}

/// Promotes a transient tray popup to the OS foreground even when opened from the taskbar.
///
/// # Safety
/// `hwnd` must be a live Win32 window handle belonging to the current process.
unsafe fn force_foreground_popup(hwnd: HWND) {
    // SAFETY: Caller guarantees `hwnd` is live; `SetForegroundWindow` is tried first and
    // thread input attachment is always unwound by `ThreadInputAttachGuard`.
    unsafe {
        if SetForegroundWindow(hwnd).as_bool() {
            let _ = SetActiveWindow(hwnd);
            return;
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let _attach = ThreadInputAttachGuard::try_attach(cur_tid, fg_tid);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetActiveWindow(hwnd);
    }
}

pub(crate) fn configure_transient_popup_window(
    phys_anchor_x: i32,
    phys_anchor_y: i32,
    phys_visual_w: i32,
    phys_visual_h: i32,
    phys_shadow_margin: i32,
) {
    let Some(hwnd) = resolve_or_register_role_popup_hwnd(WindowRole::TrayMenu) else {
        return;
    };

    // SAFETY: `hwnd` was resolved and registered under `WindowRole::TrayMenu` after validating
    // process ownership and role exclusivity; disables DWM frame, clamps to monitor work area,
    // and promotes the popup to the foreground.
    unsafe {
        suppress_dwm_frame_and_shadow(hwnd);

        let shadow_pad = phys_shadow_margin.max(0);
        global_window_chrome().set_tray_shadow_margin_phys(shadow_pad);
        let (nc_w, nc_h) = non_client_size_delta(hwnd);
        let vis_w = phys_visual_w.max(120);
        let vis_h = phys_visual_h.max(80);
        let total_w = vis_w + shadow_pad * 2 + nc_w;
        let total_h = vis_h + shadow_pad * 2 + nc_h;

        let (vis_x, vis_y) = if let Some(work_area) =
            monitor_work_area_at_point(phys_anchor_x, phys_anchor_y)
        {
            compute_transient_popup_origin(phys_anchor_x, phys_anchor_y, vis_w, vis_h, work_area, 8)
        } else {
            (phys_anchor_x - vis_w, phys_anchor_y - vis_h)
        };

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            vis_x - shadow_pad,
            vis_y - shadow_pad,
            total_w,
            total_h,
            SWP_NOOWNERZORDER,
        );
        force_foreground_popup(hwnd);
    }
}

pub(crate) fn register_hover_preview_window() {
    let _ = resolve_or_register_role_popup_hwnd(WindowRole::HoverPreview);
}

pub(crate) fn reset_hover_preview_window() {
    // Unregister only the active role and preview hit-test state; keep pending-destroy HWND
    // entries in `global_subclass_chain_table()` until `WM_NCDESTROY` completes.
    global_window_roles().unregister(WindowRole::HoverPreview);
    global_window_chrome().set_hover_card_rect_phys(None);
    CONFIGURED_PREVIEW_HWND.store(0, Ordering::Release);
}

fn point_inside_preview_card_rect(rect: &RECT, screen_x: i32, screen_y: i32) -> bool {
    let rel_l = PREVIEW_CARD_REL_L.load(Ordering::Acquire);
    let rel_t = PREVIEW_CARD_REL_T.load(Ordering::Acquire);
    let rel_r = PREVIEW_CARD_REL_R.load(Ordering::Acquire);
    let rel_b = PREVIEW_CARD_REL_B.load(Ordering::Acquire);
    RoundedBox {
        left: rect.left + rel_l,
        top: rect.top + rel_t,
        right: rect.left + rel_r,
        bottom: rect.top + rel_b,
        radius: PREVIEW_CARD_RADIUS_PHYS.load(Ordering::Acquire),
    }
    .contains_point(screen_x, screen_y, false)
}

unsafe extern "system" fn preview_passthrough_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if msg == WM_NCHITTEST {
        let sx = (lparam.0 & 0xFFFF) as i16 as i32;
        let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        let mut rect = RECT::default();
        // SAFETY: `GetWindowRect` is a read-only Win32 query on the live preview `hwnd`.
        if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() }
            && !point_inside_preview_card_rect(&rect, sx, sy)
        {
            return LRESULT(HTTRANSPARENT as isize);
        }
    }
    // SAFETY: Forwards the message to the original toolkit `WNDPROC` and retires on `WM_NCDESTROY`.
    unsafe { forward_to_original_wndproc(hwnd, msg, wparam, lparam) }
}

pub(crate) fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
    let Some(preview_hwnd) = resolve_or_register_role_popup_hwnd(WindowRole::HoverPreview) else {
        return true;
    };
    let Some((main_l, main_t, main_r, main_b)) = main_window_visual_rect() else {
        return true;
    };
    let shadow_pad = placement.phys_shadow_margin.max(0);
    let (nc_w, nc_h) = non_client_size_delta(preview_hwnd);
    let canvas_w = placement.phys_canvas_w.max(24);
    let canvas_h = placement.phys_canvas_h.max(24);
    let card_w = placement.phys_card_w.clamp(24, canvas_w);
    let card_h = placement.phys_card_h.clamp(24, canvas_h);
    let card_radius = placement.phys_card_radius.max(0);
    let total_w = canvas_w + shadow_pad * 2 + nc_w;
    let total_h = canvas_h + shadow_pad * 2 + nc_h;
    let gap = placement.gap_phys.max(0);

    // SAFETY: `preview_hwnd` was validated by `IsWindow`; disables DWM frame once per HWND,
    // installs `preview_passthrough_wndproc`, and positions beside the main panel with `SWP_NOACTIVATE`.
    unsafe {
        let preview_raw = preview_hwnd.0 as usize;
        let wrapper_addr = preview_passthrough_wndproc as *const () as usize as isize;
        global_subclass_chain_table().register_wrapper_proc(wrapper_addr);

        if CONFIGURED_PREVIEW_HWND.load(Ordering::Acquire) != preview_raw {
            suppress_dwm_frame_and_shadow(preview_hwnd);
            let cur_ex = GetWindowLongPtrW(preview_hwnd, GWL_EXSTYLE);
            let desired_ex =
                (cur_ex & !(WS_EX_TRANSPARENT.0 as isize) & !(WS_EX_NOACTIVATE.0 as isize))
                    | (WS_EX_TOOLWINDOW.0 as isize);
            if desired_ex != cur_ex {
                let _ = SetWindowLongPtrW(preview_hwnd, GWL_EXSTYLE, desired_ex);
            }
            install_wndproc_subclass(preview_hwnd, wrapper_addr);
            CONFIGURED_PREVIEW_HWND.store(preview_raw, Ordering::Release);
        }

        let main_hwnd = resolve_registered_main_hwnd().unwrap_or(preview_hwnd);
        let monitor = MonitorFromWindow(main_hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let pad_y = (canvas_h - card_h).max(0) / 2;
        let (vis_x, vis_y, on_left) = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let work = info.rcWork;
            let fits_left = main_l - gap - card_w >= work.left + 4;
            let fits_right = main_r + gap + card_w <= work.right - 4;
            let on_left = fits_left || !fits_right;
            let x = if on_left {
                main_l - gap - canvas_w
            } else {
                main_r + gap
            };
            let anchor_y = placement.phys_row_center_y.clamp(main_t, main_b);
            let min_vis_y = work.top + 6 - pad_y;
            let max_vis_y = (work.bottom - 6 - pad_y - card_h).max(min_vis_y);
            let y = (anchor_y - canvas_h / 2).clamp(min_vis_y, max_vis_y);
            (x, y, on_left)
        } else {
            (
                main_l - gap - canvas_w,
                placement.phys_row_center_y - canvas_h / 2,
                true,
            )
        };

        let rel_l = if on_left {
            shadow_pad + (canvas_w - card_w)
        } else {
            shadow_pad
        };
        let rel_t = shadow_pad + pad_y;
        PREVIEW_CARD_REL_L.store(rel_l, Ordering::Release);
        PREVIEW_CARD_REL_T.store(rel_t, Ordering::Release);
        PREVIEW_CARD_REL_R.store(rel_l + card_w, Ordering::Release);
        PREVIEW_CARD_REL_B.store(rel_t + card_h, Ordering::Release);
        PREVIEW_CARD_RADIUS_PHYS.store(card_radius, Ordering::Release);

        let target_x = vis_x - shadow_pad;
        let target_y = vis_y - shadow_pad;
        global_window_chrome().set_hover_card_rect_phys(Some((
            target_x + rel_l,
            target_y + rel_t,
            target_x + rel_l + card_w,
            target_y + rel_t + card_h,
        )));

        let already_visible = IsWindowVisible(preview_hwnd).as_bool();
        let mut cur_rect = RECT::default();
        let got_rect = GetWindowRect(preview_hwnd, &mut cur_rect).is_ok();
        let same_size = got_rect
            && (cur_rect.right - cur_rect.left) == total_w
            && (cur_rect.bottom - cur_rect.top) == total_h;
        let same_pos = got_rect && cur_rect.left == target_x && cur_rect.top == target_y;
        if !(already_visible && same_size && same_pos) {
            let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS;
            if same_size {
                flags |= SWP_NOSIZE;
            }
            if same_pos {
                flags |= SWP_NOMOVE;
            }
            if already_visible {
                flags |= SWP_NOZORDER;
            } else {
                flags |= SWP_SHOWWINDOW;
            }
            let _ = SetWindowPos(
                preview_hwnd,
                if already_visible {
                    None
                } else {
                    Some(HWND_TOPMOST)
                },
                target_x,
                target_y,
                total_w,
                total_h,
                flags,
            );
        }
        on_left
    }
}

pub(crate) fn activate_hover_preview_popup() {
    if !is_own_process_foreground() {
        return;
    }
    let roles = global_window_roles();
    let cached = roles.get(WindowRole::HoverPreview);
    if cached == 0 || roles.is_reserved_for_other_role(cached, WindowRole::HoverPreview) {
        return;
    }
    let hwnd = HWND(cached as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` and `IsWindowVisible` validate `hwnd`; `SetForegroundWindow` activates
    // the visible same-process popup in-place without changing its bounds or Z-order.
    unsafe {
        if IsWindow(Some(hwnd)).as_bool()
            && IsWindowVisible(hwnd).as_bool()
            && GetForegroundWindow() != hwnd
        {
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

pub(crate) fn restore_main_window_focus_from_hover_preview() {
    let preview_cached = global_window_roles().get(WindowRole::HoverPreview);
    if preview_cached == 0 {
        return;
    }
    let Some(main_hwnd) = resolve_registered_main_hwnd() else {
        return;
    };
    // SAFETY: `GetForegroundWindow` is read-only; only transfers activation back to `main_hwnd`
    // when the hover preview popup itself currently holds foreground activation.
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0 as usize == preview_cached
            && IsWindow(Some(main_hwnd)).as_bool()
            && IsWindowVisible(main_hwnd).as_bool()
        {
            let _ = SetForegroundWindow(main_hwnd);
        }
    }
}

pub(crate) fn hide_hover_preview_popup() {
    restore_main_window_focus_from_hover_preview();
    let roles = global_window_roles();
    let cached = roles.get(WindowRole::HoverPreview);
    if cached == 0 {
        return;
    }
    if roles.is_reserved_for_other_role(cached, WindowRole::HoverPreview) {
        roles.unregister(WindowRole::HoverPreview);
        return;
    }
    let hwnd = HWND(cached as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` validates the cached HWND before hiding it via `ShowWindow(SW_HIDE)`.
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            roles.unregister(WindowRole::HoverPreview);
        }
    }
}

pub(crate) fn is_cursor_over_main_window() -> Option<bool> {
    let hwnd = resolve_registered_main_hwnd()?;
    let dpi = query_window_dpi(hwnd);
    let chrome = global_window_chrome();
    let margin = chrome.main_shadow_margin_phys(dpi);
    let radius = chrome.main_corner_radius_phys(dpi);
    // SAFETY: `hwnd` was validated by `IsWindow`; `GetCursorPos` and `GetWindowRect`
    // are read-only Win32 queries populating stack structs.
    unsafe {
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
            let hit = RoundedBox {
                left: rect.left + margin,
                top: rect.top + margin,
                right: rect.right - margin,
                bottom: rect.bottom - margin,
                radius,
            }
            .contains_point(pt.x, pt.y, true);
            Some(hit)
        } else {
            None
        }
    }
}

pub(crate) fn is_cursor_over_hover_preview() -> Option<bool> {
    let cached = global_window_roles().get(WindowRole::HoverPreview);
    if cached == 0 {
        return Some(false);
    }
    let hwnd = HWND(cached as *mut core::ffi::c_void);
    // SAFETY: Validates `hwnd` and visibility before querying cursor and window rects.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return Some(false);
        }
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
            Some(point_inside_preview_card_rect(&rect, pt.x, pt.y))
        } else {
            None
        }
    }
}

pub(crate) fn is_cursor_over_tray_menu() -> Option<bool> {
    let hwnd = resolve_or_register_role_popup_hwnd(WindowRole::TrayMenu)?;
    // SAFETY: Validates `hwnd` liveness and visibility before reading cursor and window rects.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
            let shadow_pad = global_window_chrome().tray_shadow_margin_phys().max(0);
            let (nc_w, nc_h) = non_client_size_delta(hwnd);
            let left = rect.left + shadow_pad;
            let top = rect.top + shadow_pad;
            let right = rect.right - shadow_pad - nc_w;
            let bottom = rect.bottom - shadow_pad - nc_h;
            Some(pt.x >= left && pt.x < right && pt.y >= top && pt.y < bottom)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_card_hit_test_uses_shared_rounded_box_geometry() {
        PREVIEW_CARD_REL_L.store(20, Ordering::Release);
        PREVIEW_CARD_REL_T.store(10, Ordering::Release);
        PREVIEW_CARD_REL_R.store(120, Ordering::Release);
        PREVIEW_CARD_REL_B.store(110, Ordering::Release);
        PREVIEW_CARD_RADIUS_PHYS.store(14, Ordering::Release);

        let rect = RECT {
            left: 100,
            top: 200,
            right: 260,
            bottom: 340,
        };
        assert!(point_inside_preview_card_rect(&rect, 170, 260));
        assert!(!point_inside_preview_card_rect(&rect, 110, 260));
        assert!(!point_inside_preview_card_rect(&rect, 120, 210));
    }

    #[test]
    fn tray_and_preview_reset_clears_roles_without_touching_subclass_entries() {
        let wrapper_addr = preview_passthrough_wndproc as *const () as usize as isize;
        let table = global_subclass_chain_table();
        table.register_wrapper_proc(wrapper_addr);

        global_window_chrome().set_tray_shadow_margin_phys(24);
        reset_tray_popup_window();
        assert_eq!(global_window_chrome().tray_shadow_margin_phys(), 0);
        assert_eq!(global_window_roles().get(WindowRole::TrayMenu), 0);

        reset_hover_preview_window();
        assert_eq!(global_window_roles().get(WindowRole::HoverPreview), 0);
        assert_eq!(global_window_chrome().hover_card_rect_phys(), None);
        assert_eq!(is_cursor_over_hover_preview(), Some(false));
    }
}
