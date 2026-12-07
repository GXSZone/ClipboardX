//! Main floating window and pin-sticker Win32 framing, DWM border/shadow suppression,
//! per-window `WNDPROC` rounded-corner pass-through, and work-area clamped geometry.

use std::sync::OnceLock;

use cbx_model::{
    BASE_DPI, RoundedBox, ScreenPoint, ScreenRect, WindowResizeEdge, WindowRole,
    clamp_origin_in_work_area, global_subclass_chain_table, global_window_chrome,
    global_window_roles,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMNCRENDERINGPOLICY, DWMNCRP_DISABLED, DWMWA_BORDER_COLOR,
    DWMWA_NCRENDERING_POLICY, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, RDW_INVALIDATE,
    RDW_UPDATENOW, RedrawWindow,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, ReleaseCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, DefWindowProcW, EnumWindows, GWL_EXSTYLE, GWLP_WNDPROC, GetClientRect,
    GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId,
    HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT,
    HTTOPRIGHT, HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IMAGE_ICON,
    IsIconic, IsWindow, IsWindowVisible, LR_DEFAULTSIZE, LR_SHARED, LoadImageW, MINMAXINFO,
    PostMessageW, SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOCOPYBITS,
    SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SendMessageW, SetForegroundWindow,
    SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE,
    WDA_NONE, WINDOW_DISPLAY_AFFINITY, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_NCDESTROY, WM_NCHITTEST,
    WM_NCLBUTTONDOWN, WM_SETICON, WNDPROC, WS_EX_LAYERED,
};
use windows::core::{BOOL, PCSTR, PCWSTR};

use crate::transition;

pub(crate) fn query_window_dpi(hwnd: HWND) -> u32 {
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

pub(crate) fn shadow_margin_for_hwnd(hwnd: HWND) -> i32 {
    global_window_chrome().main_shadow_margin_phys(query_window_dpi(hwnd))
}

fn corner_radius_for_hwnd(hwnd: HWND) -> i32 {
    global_window_chrome().main_corner_radius_phys(query_window_dpi(hwnd))
}

pub(crate) fn is_hwnd_live(raw: usize) -> bool {
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` is a read-only Win32 liveness check.
    unsafe { IsWindow(Some(hwnd)).as_bool() }
}

fn is_substantial_live_hwnd(hwnd: HWND) -> bool {
    // SAFETY: `IsWindow` and `GetWindowRect` are read-only Win32 queries.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return false;
        }
        (rect.right - rect.left) >= 30 && (rect.bottom - rect.top) >= 30
    }
}

fn is_substantial_visible_hwnd(hwnd: HWND) -> Option<i64> {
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

fn is_layered_window(hwnd: HWND) -> bool {
    // SAFETY: `GetWindowLongPtrW` is a read-only extended style query on `hwnd`.
    unsafe { (GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_LAYERED.0 as isize) != 0 }
}

const fn display_affinity_for_capture_protection(enabled: bool) -> WINDOW_DISPLAY_AFFINITY {
    if enabled {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    }
}

fn apply_capture_protection_to_hwnd(hwnd: HWND, enabled: bool) -> bool {
    let affinity = display_affinity_for_capture_protection(enabled);
    // SAFETY: `hwnd` is a live top-level window belonging to the current process;
    // `SetWindowDisplayAffinity` atomically updates OS screen-capture exclusion.
    unsafe { SetWindowDisplayAffinity(hwnd, affinity).is_ok() }
}

fn register_main_hwnd(raw: usize) {
    global_window_roles().register(WindowRole::Main, raw);
    if global_window_chrome().desired_capture_protection() {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = apply_capture_protection_to_hwnd(hwnd, true);
    }
}

pub(crate) fn set_main_window_capture_protection(enabled: bool) -> bool {
    global_window_chrome().set_desired_capture_protection(enabled);
    let Some(hwnd) = resolve_main_hwnd() else {
        return false;
    };
    apply_capture_protection_to_hwnd(hwnd, enabled)
}

pub(crate) fn reset_main_window() {
    transition::hide_freeze_curtain();
    // Unregister only the active role binding; keep pending-destroy HWND entries in
    // `global_subclass_chain_table()` until `WM_NCDESTROY` finishes propagating to GPUI.
    global_window_roles().unregister(WindowRole::Main);
}

pub(crate) fn remember_main_window() {
    let roles = global_window_roles();
    let cached = roles.get(WindowRole::Main);
    if cached != 0 {
        let cached_hwnd = HWND(cached as *mut core::ffi::c_void);
        if !roles.is_reserved_for_other_role(cached, WindowRole::Main)
            && is_substantial_live_hwnd(cached_hwnd)
        {
            return;
        }
        roles.unregister(WindowRole::Main);
    }

    let self_pid = std::process::id();

    // SAFETY: Queries the active/foreground window of the current process and validates
    // process ownership via `GetWindowThreadProcessId` before caching the HWND.
    unsafe {
        let mut hwnd = GetActiveWindow();
        if hwnd.0.is_null() {
            hwnd = GetForegroundWindow();
        }
        if !hwnd.0.is_null() {
            let raw = hwnd.0 as usize;
            if !roles.is_reserved_for_other_role(raw, WindowRole::Main) && !is_layered_window(hwnd)
            {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == self_pid && is_substantial_visible_hwnd(hwnd).is_some() {
                    register_main_hwnd(raw);
                    return;
                }
            }
        }
    }

    struct MainFinder {
        self_pid: u32,
        best_hwnd: usize,
        best_area: i64,
    }

    unsafe extern "system" fn enum_main(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to the stack-pinned `MainFinder` for the duration of `EnumWindows`.
        let finder = unsafe { &mut *(lparam.0 as *mut MainFinder) };
        let raw = hwnd.0 as usize;
        if global_window_roles().is_reserved_for_other_role(raw, WindowRole::Main)
            || is_layered_window(hwnd)
        {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        // SAFETY: `pid` is a valid stack mutable u32.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != finder.self_pid {
            return BOOL(1);
        }
        if let Some(area) = is_substantial_visible_hwnd(hwnd)
            && area > finder.best_area
        {
            finder.best_area = area;
            finder.best_hwnd = raw;
        }
        BOOL(1)
    }

    let mut finder = MainFinder {
        self_pid,
        best_hwnd: 0,
        best_area: 0,
    };
    // SAFETY: `enum_main` executes synchronously while `finder` lives on the stack.
    let _ = unsafe {
        EnumWindows(
            Some(enum_main),
            LPARAM(&mut finder as *mut MainFinder as isize),
        )
    };
    if finder.best_hwnd != 0 {
        register_main_hwnd(finder.best_hwnd);
    }
}

pub(crate) fn resolve_main_hwnd() -> Option<HWND> {
    let roles = global_window_roles();
    let raw = roles.get(WindowRole::Main);
    if raw == 0 {
        remember_main_window();
    }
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

fn point_inside_visual_rounded_rect(hwnd: HWND, rect: &RECT, screen_x: i32, screen_y: i32) -> bool {
    let margin = shadow_margin_for_hwnd(hwnd);
    RoundedBox {
        left: rect.left + margin,
        top: rect.top + margin,
        right: rect.right - margin,
        bottom: rect.bottom - margin,
        radius: corner_radius_for_hwnd(hwnd),
    }
    .contains_point(screen_x, screen_y, true)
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
    if msg == WM_GETMINMAXINFO && lparam.0 != 0 {
        // SAFETY: For `WM_GETMINMAXINFO`, Win32 passes a valid mutable `MINMAXINFO` pointer in `lparam`.
        let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
        mmi.ptMinTrackSize.x = 32;
        mmi.ptMinTrackSize.y = 32;
        return LRESULT(0);
    }
    if msg == WM_NCHITTEST {
        let sx = (lparam.0 & 0xFFFF) as i16 as i32;
        let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        let mut rect = RECT::default();
        // SAFETY: `GetWindowRect` is a read-only Win32 query on the live `hwnd`.
        if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() }
            && !point_inside_visual_rounded_rect(hwnd, &rect, sx, sy)
        {
            return LRESULT(HTTRANSPARENT as isize);
        }
    }
    // SAFETY: Forwards the message to the original toolkit `WNDPROC` and retires on `WM_NCDESTROY`.
    unsafe { forward_to_original_wndproc(hwnd, msg, wparam, lparam) }
}

/// Disables OS DWM non-client shadow, system rounding, and 1px rectangular border so custom
/// transparent shadows fade cleanly without rectangular frame artifacts.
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

pub(crate) fn configure_custom_shadow_window(phys_shadow_margin: i32, phys_corner_radius: i32) {
    let Some(hwnd) = resolve_main_hwnd() else {
        global_window_chrome().record_main_chrome(phys_shadow_margin, phys_corner_radius, BASE_DPI);
        return;
    };
    let dpi = query_window_dpi(hwnd);
    global_window_chrome().record_main_chrome(phys_shadow_margin, phys_corner_radius, dpi);

    let hwnd_raw = hwnd.0 as usize;
    let wrapper_addr = shadow_passthrough_wndproc as *const () as usize as isize;
    global_subclass_chain_table().register_wrapper_proc(wrapper_addr);
    if global_subclass_chain_table().lookup(hwnd_raw).is_some() {
        return;
    }

    // SAFETY: `hwnd` was validated by `IsWindow`; disables DWM non-client shadow/border/rounding,
    // chains `GWLP_WNDPROC` once per HWND, and binds the embedded executable brand icon.
    unsafe {
        suppress_dwm_frame_and_shadow(hwnd);
        install_wndproc_subclass(hwnd, wrapper_addr);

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

pub(crate) fn configure_pin_sticker_window() {
    let self_pid = std::process::id();
    let roles = global_window_roles();

    // SAFETY: Validates process ownership and role mutual exclusion before applying idempotent
    // DWM frame/border/rounding suppression to active pin-sticker windows.
    unsafe {
        let active = GetActiveWindow();
        if !active.0.is_null() {
            let raw = active.0 as usize;
            if !roles.is_reserved_for_other_role(raw, WindowRole::PinSticker) {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(active, Some(&mut pid));
                if pid == self_pid
                    && !is_layered_window(active)
                    && is_substantial_visible_hwnd(active).is_some()
                {
                    roles.register_with_liveness(WindowRole::PinSticker, raw, is_hwnd_live);
                    suppress_dwm_frame_and_shadow(active);
                    return;
                }
            }
        }

        struct StickerSuppressor {
            self_pid: u32,
        }

        unsafe extern "system" fn enum_stickers(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to stack-pinned `StickerSuppressor` for `EnumWindows`.
            let ctx = unsafe { &*(lparam.0 as *const StickerSuppressor) };
            let raw = hwnd.0 as usize;
            let roles = global_window_roles();
            if roles.is_reserved_for_other_role(raw, WindowRole::PinSticker) {
                return BOOL(1);
            }
            let mut pid: u32 = 0;
            // SAFETY: `pid` is a valid stack mutable u32.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == ctx.self_pid
                && !is_layered_window(hwnd)
                && is_substantial_visible_hwnd(hwnd).is_some()
            {
                roles.register_with_liveness(WindowRole::PinSticker, raw, is_hwnd_live);
                // SAFETY: `hwnd` is a validated live window owned by the current process.
                unsafe {
                    suppress_dwm_frame_and_shadow(hwnd);
                }
            }
            BOOL(1)
        }

        let ctx = StickerSuppressor { self_pid };
        let _ = EnumWindows(
            Some(enum_stickers),
            LPARAM(&ctx as *const StickerSuppressor as isize),
        );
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

pub(crate) fn main_window_visual_rect() -> Option<ScreenRect> {
    let hwnd = resolve_main_hwnd()?;
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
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

pub(crate) fn main_window_visual_origin() -> Option<ScreenPoint> {
    let hwnd = resolve_main_hwnd()?;
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
    let mut rect = RECT::default();
    // SAFETY: `hwnd` was validated by `IsWindow`; `GetWindowRect` populates `rect`.
    if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
        Some((rect.left + shadow_pad, rect.top + shadow_pad))
    } else {
        None
    }
}

pub(crate) fn move_main_window_visual_to(phys_visual_x: i32, phys_visual_y: i32) -> bool {
    let Some(hwnd) = resolve_main_hwnd() else {
        return false;
    };
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
    // SAFETY: `hwnd` was validated by `IsWindow`; `SetWindowPos` translates the outer window
    // origin without altering size, z-order, or active focus.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            phys_visual_x - shadow_pad,
            phys_visual_y - shadow_pad,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        )
        .is_ok()
    }
}

pub(crate) fn apply_main_window_visual_bounds(
    phys_vis_x: i32,
    phys_vis_y: i32,
    phys_vis_w: i32,
    phys_vis_h: i32,
    topmost: Option<bool>,
) -> bool {
    let Some(hwnd) = resolve_main_hwnd() else {
        return false;
    };
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
    let (nc_w, nc_h) = non_client_size_delta(hwnd);
    let total_w = phys_vis_w.max(24) + shadow_pad * 2 + nc_w;
    let total_h = phys_vis_h.max(24) + shadow_pad * 2 + nc_h;
    let z_order = topmost.map(|top| if top { HWND_TOPMOST } else { HWND_NOTOPMOST });
    let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS;
    if z_order.is_none() {
        flags |= SWP_NOZORDER;
    }
    // SAFETY: `hwnd` was validated by `IsWindow`; atomically updates outer window position and size.
    unsafe {
        SetWindowPos(
            hwnd,
            z_order,
            phys_vis_x - shadow_pad,
            phys_vis_y - shadow_pad,
            total_w,
            total_h,
            flags,
        )
        .is_ok()
    }
}

pub(crate) fn flush_main_window_paint() {
    let Some(hwnd) = resolve_main_hwnd() else {
        return;
    };
    // SAFETY: `hwnd` was validated by `IsWindow`; triggers a synchronous `WM_PAINT` to present
    // the freshly resized swapchain immediately when no GPUI `App` borrow is held.
    unsafe {
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
    }
}

pub(crate) fn predict_clamped_visual_origin(
    phys_visual_width: i32,
    phys_visual_height: i32,
    preferred_visual_origin: Option<ScreenPoint>,
    phys_edge_margin: i32,
) -> Option<ScreenPoint> {
    let hwnd = resolve_main_hwnd()?;
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
    let vis_w = phys_visual_width.max(24);
    let vis_h = phys_visual_height.max(24);
    let edge_margin = phys_edge_margin.max(0);

    // SAFETY: Read-only Win32 queries (`GetWindowRect`, `MonitorFromWindow`, `GetMonitorInfoW`).
    unsafe {
        let mut current_rect = RECT::default();
        if GetWindowRect(hwnd, &mut current_rect).is_err() {
            return None;
        }
        let preferred = preferred_visual_origin.unwrap_or((
            current_rect.left + shadow_pad,
            current_rect.top + shadow_pad,
        ));
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let w = info.rcWork;
            Some(clamp_origin_in_work_area(
                (w.left, w.top, w.right, w.bottom),
                vis_w,
                vis_h,
                preferred,
                edge_margin,
            ))
        } else {
            Some(preferred)
        }
    }
}

pub(crate) fn resize_main_window_clamped(
    phys_visual_width: i32,
    phys_visual_height: i32,
    preferred_visual_origin: Option<ScreenPoint>,
    phys_edge_margin: i32,
) -> Option<ScreenPoint> {
    let hwnd = resolve_main_hwnd()?;
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
    let (nc_w, nc_h) = non_client_size_delta(hwnd);
    let vis_w = phys_visual_width.max(24);
    let vis_h = phys_visual_height.max(24);
    let total_w = vis_w + shadow_pad * 2 + nc_w;
    let total_h = vis_h + shadow_pad * 2 + nc_h;
    let edge_margin = phys_edge_margin.max(0);

    // SAFETY: `hwnd` was validated by `IsWindow`; queries current monitor work area and
    // updates window bounds atomically via `SetWindowPos` without changing z-order or focus.
    unsafe {
        let mut current_rect = RECT::default();
        if GetWindowRect(hwnd, &mut current_rect).is_err() {
            return None;
        }
        let preferred = preferred_visual_origin.unwrap_or((
            current_rect.left + shadow_pad,
            current_rect.top + shadow_pad,
        ));

        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (vis_x, vis_y) = if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let w = info.rcWork;
            clamp_origin_in_work_area(
                (w.left, w.top, w.right, w.bottom),
                vis_w,
                vis_h,
                preferred,
                edge_margin,
            )
        } else {
            preferred
        };

        let _ = SetWindowPos(
            hwnd,
            None,
            vis_x - shadow_pad,
            vis_y - shadow_pad,
            total_w,
            total_h,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOCOPYBITS,
        );
        Some((vis_x, vis_y))
    }
}

pub(crate) fn set_main_window_topmost(topmost: bool) {
    let Some(hwnd) = resolve_main_hwnd() else {
        return;
    };
    let z_insert = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    // SAFETY: `hwnd` was validated by `IsWindow`; flags preserve geometry and avoid focus steal.
    unsafe {
        let _ = SetWindowPos(
            hwnd,
            Some(z_insert),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
    }
}

pub(crate) fn set_main_window_visible(visible: bool) -> bool {
    if !visible {
        transition::hide_freeze_curtain();
    }
    let Some(hwnd) = resolve_main_hwnd() else {
        return false;
    };
    if !visible {
        let _ = transition::set_window_cloaked(hwnd, false);
    }
    let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
    // SAFETY: `hwnd` was validated by `IsWindow`; `ShowWindow(SW_SHOWNOACTIVATE / SW_HIDE)`
    // toggles resident visibility without destroying the surface or stealing external focus.
    unsafe {
        let _ = ShowWindow(hwnd, cmd);
    }
    true
}

pub(crate) fn bring_main_window_to_front(keep_topmost: bool) {
    let Some(hwnd) = resolve_main_hwnd() else {
        return;
    };
    // SAFETY: `hwnd` was validated by `IsWindow`; restores/shows the window only when needed,
    // promotes z-order without redundant `SetWindowPos` churn, and requests foreground focus.
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
        );
        if !keep_topmost {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_NOTOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

pub(crate) fn begin_native_window_drag() {
    post_nc_lbutton_down(HTCAPTION);
}

pub(crate) fn begin_native_window_resize(edge: WindowResizeEdge) {
    let hit_test = match edge {
        WindowResizeEdge::Top => HTTOP,
        WindowResizeEdge::TopRight => HTTOPRIGHT,
        WindowResizeEdge::Right => HTRIGHT,
        WindowResizeEdge::BottomRight => HTBOTTOMRIGHT,
        WindowResizeEdge::Bottom => HTBOTTOM,
        WindowResizeEdge::BottomLeft => HTBOTTOMLEFT,
        WindowResizeEdge::Left => HTLEFT,
        WindowResizeEdge::TopLeft => HTTOPLEFT,
    };
    post_nc_lbutton_down(hit_test);
}

fn post_nc_lbutton_down(hit_test: u32) {
    let Some(hwnd) = resolve_main_hwnd() else {
        return;
    };
    // SAFETY: `hwnd` was validated by `resolve_main_hwnd`; `GetCursorPos` reads the cursor;
    // `ReleaseCapture` + `PostMessageW` queues `WM_NCLBUTTONDOWN` asynchronously so GPUI
    // releases its active `App` RefCell borrow before Win32 enters its modal move/resize loop.
    unsafe {
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let packed_pos = (((pt.y as i16 as u16) as usize) << 16) | ((pt.x as i16 as u16) as usize);
        let _ = ReleaseCapture();
        let _ = PostMessageW(
            Some(hwnd),
            WM_NCLBUTTONDOWN,
            WPARAM(hit_test as usize),
            LPARAM(packed_pos as isize),
        );
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::{SubclassChainTable, WindowRoleRegistry};

    use super::*;
    use crate::WinWindowFrameBackend;
    use cbx_plat_window_frame::WindowFrameBackend;

    #[test]
    fn shared_window_role_registry_enforces_five_role_mutual_exclusion() {
        let reg = WindowRoleRegistry::new();
        reg.register_with_liveness(WindowRole::Main, 1001, |_| true);
        reg.register_with_liveness(WindowRole::HoverPreview, 2002, |_| true);
        reg.register_with_liveness(WindowRole::TrayMenu, 3003, |_| true);
        reg.register_with_liveness(WindowRole::FreezeCurtain, 4004, |_| true);
        reg.register_with_liveness(WindowRole::PinSticker, 5005, |_| true);
        reg.register_with_liveness(WindowRole::PinSticker, 5006, |_| true);

        assert_eq!(reg.role_of(1001), Some(WindowRole::Main));
        assert_eq!(reg.role_of(2002), Some(WindowRole::HoverPreview));
        assert_eq!(reg.role_of(3003), Some(WindowRole::TrayMenu));
        assert_eq!(reg.role_of(4004), Some(WindowRole::FreezeCurtain));
        assert_eq!(reg.role_of(5005), Some(WindowRole::PinSticker));
        assert_eq!(reg.role_of(5006), Some(WindowRole::PinSticker));
        assert!(reg.is_reserved_for_other_role(2002, WindowRole::Main));
        assert!(!reg.is_reserved_for_other_role(1001, WindowRole::Main));
    }

    #[test]
    fn capture_protection_maps_affinity_and_remembers_desired_state_without_window() {
        assert_eq!(
            display_affinity_for_capture_protection(true),
            WDA_EXCLUDEFROMCAPTURE
        );
        assert_eq!(display_affinity_for_capture_protection(false), WDA_NONE);

        let backend = WinWindowFrameBackend::new();
        backend.reset_main_window();
        assert!(!backend.set_main_window_capture_protection(true));
        assert!(global_window_chrome().desired_capture_protection());
        assert!(!backend.set_main_window_capture_protection(false));
        assert!(!global_window_chrome().desired_capture_protection());
    }

    #[test]
    fn configure_custom_shadow_records_shared_chrome_metrics() {
        let backend = WinWindowFrameBackend::new();
        backend.reset_main_window();
        backend.configure_custom_shadow_window(52, 14);
        assert_eq!(global_window_chrome().main_shadow_margin_phys(96), 52);
        assert_eq!(global_window_chrome().main_corner_radius_phys(96), 14);
        assert_eq!(global_window_chrome().main_shadow_margin_phys(144), 78);
    }

    #[test]
    fn subclass_chain_table_retains_entries_across_reset_until_ncdestroy() {
        let table = SubclassChainTable::new();
        let wrapper_a = shadow_passthrough_wndproc as *const () as usize as isize;
        let wrapper_b = 0x2000_isize;
        table.register_wrapper_proc(wrapper_a);
        table.register_wrapper_proc(wrapper_b);

        assert!(table.try_begin_install(0x101, 0x5000, wrapper_a));
        table.finalize_install(0x101, 0x5000, 0x5000);
        assert!(!table.try_begin_install(0x101, 0x5000, wrapper_a));
        assert!(!table.try_begin_install(0x202, wrapper_a, wrapper_b));
        assert!(table.try_begin_install(0x202, 0x6000, wrapper_b));
        table.finalize_install(0x202, 0x6000, 0x6000);

        // Resetting main window role never touches active subclass forwarding entries.
        reset_main_window();
        assert_eq!(table.lookup(0x101), Some(0x5000));
        assert_eq!(table.lookup(0x202), Some(0x6000));

        assert_eq!(table.take_on_ncdestroy(0x101), Some(0x5000));
        assert_eq!(table.lookup(0x101), None);
        assert_eq!(table.lookup(0x202), Some(0x6000));
    }
}
