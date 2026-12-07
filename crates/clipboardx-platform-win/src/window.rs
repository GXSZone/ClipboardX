//! Windows own-window role management, DWM frame/shadow suppression, `WM_NCHITTEST`
//! rounded-corner pass-through, borderless move/resize, and hover/tray/sticker coordination.

#![allow(unsafe_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use clipboardx_platform_shared::{
    BASE_DPI, HoverPopupPlacement, RoundedBox, ScreenPoint, ScreenRect, WindowBackend,
    WindowResizeEdge, WindowRole, WindowRoleRegistry, clamp_origin_in_work_area,
    compute_transient_popup_origin, logical_x100_to_phys, phys_to_logical_x100,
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
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, ReleaseCapture, SetActiveWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, CallWindowProcW, DefWindowProcW, EnumWindows, GWL_EXSTYLE, GWLP_WNDPROC,
    GetClientRect, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTLEFT, HTRIGHT,
    HTTOP, HTTOPLEFT, HTTOPRIGHT, HTTRANSPARENT, HWND_NOTOPMOST, HWND_TOPMOST, ICON_BIG,
    ICON_SMALL, IMAGE_ICON, IsIconic, IsWindow, IsWindowVisible, LR_DEFAULTSIZE, LR_SHARED,
    LoadImageW, MINMAXINFO, PostMessageW, SW_HIDE, SW_RESTORE, SW_SHOW, SWP_NOACTIVATE,
    SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
    SendMessageW, SetForegroundWindow, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_DISPLAY_AFFINITY, WM_ERASEBKGND,
    WM_GETMINMAXINFO, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDOWN, WM_SETICON, WNDPROC,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, PCSTR, PCWSTR};

use crate::WindowsBackend;
use crate::display::monitor_work_area_at;
use crate::focus::is_own_process_foreground;
use crate::transition;

/// Shared 5-role mutually exclusive HWND registry backed by `clipboardx-platform-shared`.
pub(crate) static WINDOW_ROLES: WindowRoleRegistry = WindowRoleRegistry::new();

static CONFIGURED_PREVIEW_HWND: AtomicUsize = AtomicUsize::new(0);
static PREVIEW_CARD_REL_L: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_REL_T: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_REL_R: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_REL_B: AtomicI32 = AtomicI32::new(0);
static PREVIEW_CARD_RADIUS_PHYS: AtomicI32 = AtomicI32::new(10);

static SHADOW_MARGIN_LOGICAL_X100: AtomicI32 = AtomicI32::new(-1);
static CORNER_RADIUS_LOGICAL_X100: AtomicI32 = AtomicI32::new(-1);
static SHADOW_MARGIN_FALLBACK_PHYS: AtomicI32 = AtomicI32::new(0);
static CORNER_RADIUS_FALLBACK_PHYS: AtomicI32 = AtomicI32::new(0);
static TRAY_SHADOW_MARGIN_PHYS: AtomicI32 = AtomicI32::new(0);
static DESIRED_CAPTURE_PROTECTION: AtomicBool = AtomicBool::new(false);

/// Per-HWND subclass forwarding table.
///
/// GPUI destroys native Win32 windows asynchronously after `window.remove_window()`, so each
/// subclassed HWND must keep its own original `WNDPROC` intact until `WM_NCDESTROY` has been
/// forwarded to GPUI. Dropping the entry prematurely causes `WM_DESTROY`/`WM_NCDESTROY` to fall
/// back to `DefWindowProcW`, leaking dead HWNDs in GPUI's VSync redraw list.
#[derive(Default)]
struct SubclassTable {
    entries: HashMap<usize, isize>,
}

impl SubclassTable {
    fn can_install(&self, hwnd_raw: usize, current_proc: isize, our_procs: &[isize]) -> bool {
        hwnd_raw != 0
            && current_proc != 0
            && !self.entries.contains_key(&hwnd_raw)
            && !our_procs.contains(&current_proc)
    }

    fn insert(&mut self, hwnd_raw: usize, orig_wndproc: isize) -> bool {
        if hwnd_raw == 0 || orig_wndproc == 0 || self.entries.contains_key(&hwnd_raw) {
            return false;
        }
        self.entries.insert(hwnd_raw, orig_wndproc);
        true
    }

    fn update_orig_wndproc(&mut self, hwnd_raw: usize, orig_wndproc: isize) {
        if let Some(slot) = self.entries.get_mut(&hwnd_raw)
            && orig_wndproc != 0
        {
            *slot = orig_wndproc;
        }
    }

    fn lookup_orig_wndproc(&self, hwnd_raw: usize) -> Option<isize> {
        self.entries.get(&hwnd_raw).copied()
    }

    fn remove_on_ncdestroy(&mut self, hwnd_raw: usize) -> Option<isize> {
        self.entries.remove(&hwnd_raw)
    }
}

static SUBCLASS_TABLE: OnceLock<Mutex<SubclassTable>> = OnceLock::new();

fn subclass_table() -> &'static Mutex<SubclassTable> {
    SUBCLASS_TABLE.get_or_init(|| Mutex::new(SubclassTable::default()))
}

fn our_subclass_procs() -> [isize; 2] {
    [
        shadow_passthrough_wndproc as *const () as usize as isize,
        preview_passthrough_wndproc as *const () as usize as isize,
    ]
}

/// Installs one of our passthrough `WNDPROC`s on `hwnd` at most once and records its original
/// procedure in `SUBCLASS_TABLE` until `WM_NCDESTROY` finishes.
///
/// # Safety
/// `hwnd` must be a live Win32 window handle belonging to the current process.
unsafe fn install_wndproc_subclass(hwnd: HWND, new_proc: isize) {
    let hwnd_raw = hwnd.0 as usize;
    let our_procs = our_subclass_procs();
    // SAFETY: Caller guarantees `hwnd` is live; `GetWindowLongPtrW` is a read-only query.
    let current_proc = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
    {
        let mut table = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
        if !table.can_install(hwnd_raw, current_proc, &our_procs) {
            return;
        }
        // Pre-register `current_proc` before swapping `GWLP_WNDPROC` so any synchronous message
        // dispatched during `SetWindowLongPtrW` still resolves the original procedure.
        table.insert(hwnd_raw, current_proc);
    }

    // SAFETY: Caller guarantees `hwnd` is live and `new_proc` is a valid `WNDPROC` pointer.
    let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, new_proc) };
    let mut table = subclass_table().lock().unwrap_or_else(|e| e.into_inner());
    if prev == 0 || our_procs.contains(&prev) {
        table.remove_on_ncdestroy(hwnd_raw);
    } else if prev != current_proc {
        table.update_orig_wndproc(hwnd_raw, prev);
    }
}

/// Forwards a window message to the HWND's original `WNDPROC` and retires the subclass table
/// entry once `WM_NCDESTROY` has finished propagating to GPUI.
unsafe fn forward_to_original_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hwnd_raw = hwnd.0 as usize;
    let orig_ptr = subclass_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lookup_orig_wndproc(hwnd_raw);
    let result = if let Some(orig_ptr) = orig_ptr {
        // SAFETY: `orig_ptr` was captured from `SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ...)` for
        // this exact HWND and remains valid through the completion of `WM_NCDESTROY`.
        unsafe {
            let orig: WNDPROC = std::mem::transmute(orig_ptr);
            CallWindowProcW(orig, hwnd, msg, wparam, lparam)
        }
    } else {
        // SAFETY: Standard Win32 fallback when no subclass entry is active for `hwnd`.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    };
    if msg == WM_NCDESTROY {
        subclass_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_on_ncdestroy(hwnd_raw);
    }
    result
}

impl WindowBackend for WindowsBackend {
    fn remember_own_window_hwnd() {
        remember_own_window_hwnd();
    }

    fn reset_own_window_hwnd() {
        reset_own_window_hwnd();
    }

    fn register_hover_preview_hwnd() {
        register_hover_preview_hwnd();
    }

    fn reset_hover_preview_popup_hwnd() {
        reset_hover_preview_popup_hwnd();
    }

    fn register_tray_popup_hwnd() {
        register_tray_popup_hwnd();
    }

    fn reset_transient_popup_hwnd() {
        WINDOW_ROLES.unregister(WindowRole::TrayMenu);
        TRAY_SHADOW_MARGIN_PHYS.store(0, Ordering::Release);
    }

    fn set_own_window_topmost(topmost: bool) {
        set_own_window_topmost(topmost);
    }

    fn set_own_window_capture_protection(enabled: bool) -> bool {
        set_own_window_capture_protection(enabled)
    }

    fn bring_own_window_to_front(keep_topmost: bool) {
        bring_own_window_to_front(keep_topmost);
    }

    fn configure_custom_shadow_window(phys_shadow_margin: i32, phys_corner_radius: i32) {
        configure_custom_shadow_window(phys_shadow_margin, phys_corner_radius);
    }

    fn configure_transient_popup_window(
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        configure_transient_popup_window(
            phys_anchor_x,
            phys_anchor_y,
            phys_visual_w,
            phys_visual_h,
            phys_shadow_margin,
        );
    }

    fn configure_pin_sticker_window() {
        configure_pin_sticker_window();
    }

    fn begin_native_window_drag() {
        post_nc_lbutton_down(HTCAPTION);
    }

    fn begin_native_window_resize(edge: WindowResizeEdge) {
        begin_window_resize(edge);
    }

    fn own_window_visual_rect() -> Option<ScreenRect> {
        own_window_visual_rect()
    }

    fn own_window_visual_origin() -> Option<ScreenPoint> {
        own_window_visual_origin()
    }

    fn move_own_window_visual_to(phys_visual_x: i32, phys_visual_y: i32) -> bool {
        move_own_window_visual_to(phys_visual_x, phys_visual_y)
    }

    fn apply_own_window_visual_bounds(
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        topmost: Option<bool>,
    ) -> bool {
        apply_own_window_visual_bounds(phys_vis_x, phys_vis_y, phys_vis_w, phys_vis_h, topmost)
    }

    fn predict_clamped_visual_origin(
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        predict_clamped_visual_origin(
            phys_visual_width,
            phys_visual_height,
            preferred_visual_origin,
            phys_edge_margin,
        )
    }

    fn resize_own_window_clamped(
        phys_visual_width: i32,
        phys_visual_height: i32,
        preferred_visual_origin: Option<ScreenPoint>,
        phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        resize_own_window_clamped(
            phys_visual_width,
            phys_visual_height,
            preferred_visual_origin,
            phys_edge_margin,
        )
    }

    fn flush_own_window_paint() {
        flush_own_window_paint();
    }

    fn begin_atomic_window_transition(
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_vis_w: i32,
        phys_vis_h: i32,
        flush_before_capture: bool,
    ) -> bool {
        transition::begin_atomic_window_transition(
            phys_vis_x,
            phys_vis_y,
            phys_vis_w,
            phys_vis_h,
            flush_before_capture,
        )
    }

    fn finish_atomic_window_transition(wait_vsync: bool) {
        transition::finish_atomic_window_transition(wait_vsync);
    }

    fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
        position_hover_preview_popup(placement)
    }

    fn hide_hover_preview_popup() {
        hide_hover_preview_popup();
    }

    fn activate_hover_preview_popup() {
        activate_hover_preview_popup();
    }

    fn restore_main_window_focus_from_hover_preview() {
        restore_main_window_focus_from_hover_preview();
    }

    fn is_cursor_over_own_window() -> Option<bool> {
        is_cursor_over_own_window()
    }

    fn is_cursor_over_hover_preview() -> Option<bool> {
        is_cursor_over_hover_preview()
    }

    fn is_cursor_over_tray_menu() -> Option<bool> {
        is_cursor_over_tray_menu()
    }
}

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

pub(crate) fn shadow_margin_for_hwnd(hwnd: HWND) -> i32 {
    let logical_x100 = SHADOW_MARGIN_LOGICAL_X100.load(Ordering::Acquire);
    if logical_x100 >= 0 {
        logical_x100_to_phys(logical_x100, query_window_dpi(hwnd))
    } else {
        SHADOW_MARGIN_FALLBACK_PHYS.load(Ordering::Acquire).max(0)
    }
}

fn corner_radius_for_hwnd(hwnd: HWND) -> i32 {
    let logical_x100 = CORNER_RADIUS_LOGICAL_X100.load(Ordering::Acquire);
    if logical_x100 >= 0 {
        logical_x100_to_phys(logical_x100, query_window_dpi(hwnd))
    } else {
        CORNER_RADIUS_FALLBACK_PHYS.load(Ordering::Acquire).max(0)
    }
}

pub(crate) fn is_hwnd_live(raw: usize) -> bool {
    if raw == 0 {
        return false;
    }
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` is a read-only Win32 liveness check.
    unsafe { IsWindow(Some(hwnd)).as_bool() }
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

pub(crate) fn register_main_hwnd(raw: usize) {
    WINDOW_ROLES.register(WindowRole::Main, raw);
    if DESIRED_CAPTURE_PROTECTION.load(Ordering::Acquire) {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let _ = apply_capture_protection_to_hwnd(hwnd, true);
    }
}

fn set_own_window_capture_protection(enabled: bool) -> bool {
    DESIRED_CAPTURE_PROTECTION.store(enabled, Ordering::Release);
    let Some(hwnd) = resolve_own_hwnd() else {
        return false;
    };
    apply_capture_protection_to_hwnd(hwnd, enabled)
}

pub(crate) fn reset_own_window_hwnd() {
    transition::hide_freeze_curtain();
    // Only clear the active role binding; keep any pending-destroy HWND entry in `SUBCLASS_TABLE`
    // so GPUI's asynchronous `DestroyWindow` still delivers `WM_DESTROY`/`WM_NCDESTROY`.
    WINDOW_ROLES.unregister(WindowRole::Main);
}

fn remember_own_window_hwnd() {
    let cached = WINDOW_ROLES.get(WindowRole::Main);
    if cached != 0 {
        let cached_hwnd = HWND(cached as *mut core::ffi::c_void);
        if !WINDOW_ROLES.is_reserved_for_other_role(cached, WindowRole::Main)
            && is_substantial_visible_hwnd(cached_hwnd).is_some()
        {
            return;
        }
        WINDOW_ROLES.unregister(WindowRole::Main);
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
            if !WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::Main) {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == self_pid && is_substantial_visible_hwnd(hwnd).is_some() {
                    register_main_hwnd(raw);
                    return;
                }
            }
        }
    }

    // Fallback when launched or woken behind an elevated window / Windows ForegroundLock:
    // enumerate visible top-level windows of our own process and pick the main panel HWND.
    struct MainFinder {
        self_pid: u32,
        best_hwnd: usize,
        best_area: i64,
    }

    unsafe extern "system" fn enum_main(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to the stack-pinned `MainFinder` for the duration of `EnumWindows`.
        let finder = unsafe { &mut *(lparam.0 as *mut MainFinder) };
        let raw = hwnd.0 as usize;
        if WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::Main) {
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

pub(crate) fn resolve_own_hwnd() -> Option<HWND> {
    let raw = WINDOW_ROLES.get(WindowRole::Main);
    if raw == 0 {
        remember_own_window_hwnd();
    }
    let raw = WINDOW_ROLES.get(WindowRole::Main);
    if raw == 0 {
        return None;
    }
    if is_hwnd_live(raw) {
        Some(HWND(raw as *mut core::ffi::c_void))
    } else {
        WINDOW_ROLES.unregister(WindowRole::Main);
        None
    }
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
    // SAFETY: Forwards the message to this HWND's original GPUI WNDPROC and cleans up on
    // `WM_NCDESTROY`.
    unsafe { forward_to_original_wndproc(hwnd, msg, wparam, lparam) }
}

/// Disables OS DWM non-client shadow, Win11 system 8px rounding, and Win11 1px rectangular
/// window border (`DWMWA_COLOR_NONE = 0xFFFFFFFE`) so custom diffused GPUI shadows fade to
/// pure zero-alpha with no rectangular outer box artifact.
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

fn configure_custom_shadow_window(phys_shadow_margin: i32, phys_corner_radius: i32) {
    let clamped_margin = phys_shadow_margin.max(0);
    let clamped_radius = phys_corner_radius.max(0);
    SHADOW_MARGIN_FALLBACK_PHYS.store(clamped_margin, Ordering::Release);
    CORNER_RADIUS_FALLBACK_PHYS.store(clamped_radius, Ordering::Release);
    let Some(hwnd) = resolve_own_hwnd() else {
        return;
    };
    let dpi = query_window_dpi(hwnd);
    SHADOW_MARGIN_LOGICAL_X100.store(phys_to_logical_x100(clamped_margin, dpi), Ordering::Release);
    CORNER_RADIUS_LOGICAL_X100.store(phys_to_logical_x100(clamped_radius, dpi), Ordering::Release);
    let hwnd_raw = hwnd.0 as usize;
    let already_subclassed = subclass_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lookup_orig_wndproc(hwnd_raw)
        .is_some();
    if already_subclassed {
        return;
    }

    // SAFETY: `hwnd` was validated by `IsWindow`; disables DWM non-client shadow/border/rounding
    // and chains `GWLP_WNDPROC` once per HWND for shadow hit-test passthrough.
    unsafe {
        suppress_dwm_frame_and_shadow(hwnd);
        install_wndproc_subclass(
            hwnd,
            shadow_passthrough_wndproc as *const () as usize as isize,
        );

        // Bind embedded exe icon resource (ID 1 generated by winresource) to the live HWND
        // so Alt+Tab and window switchers display the brand icon.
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

fn resolve_or_register_tray_popup_hwnd() -> Option<HWND> {
    let cached = WINDOW_ROLES.get(WindowRole::TrayMenu);
    if cached != 0 {
        if !WINDOW_ROLES.is_reserved_for_other_role(cached, WindowRole::TrayMenu)
            && is_hwnd_live(cached)
        {
            return Some(HWND(cached as *mut core::ffi::c_void));
        }
        WINDOW_ROLES.unregister(WindowRole::TrayMenu);
    }

    let self_pid = std::process::id();

    // SAFETY: Checks the active/foreground window first, then falls back to `EnumWindows`,
    // always consulting `WINDOW_ROLES.is_reserved_for_other_role` so no other role is matched.
    unsafe {
        let mut candidate = GetActiveWindow();
        if candidate.0.is_null() {
            candidate = GetForegroundWindow();
        }
        if !candidate.0.is_null() {
            let raw = candidate.0 as usize;
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(candidate, Some(&mut pid));
            if pid == self_pid
                && !is_layered_window(candidate)
                && !WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::TrayMenu)
            {
                WINDOW_ROLES.register(WindowRole::TrayMenu, raw);
                return Some(candidate);
            }
        }

        struct PopupFinder {
            self_pid: u32,
            found: usize,
        }
        unsafe extern "system" fn enum_popup(h: HWND, lp: LPARAM) -> BOOL {
            // SAFETY: `lp` points to stack-pinned `PopupFinder` during `EnumWindows`.
            let f = unsafe { &mut *(lp.0 as *mut PopupFinder) };
            let raw = h.0 as usize;
            if WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::TrayMenu) {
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
        let mut finder = PopupFinder { self_pid, found: 0 };
        let _ = EnumWindows(
            Some(enum_popup),
            LPARAM(&mut finder as *mut PopupFinder as isize),
        );
        if finder.found != 0 {
            WINDOW_ROLES.register(WindowRole::TrayMenu, finder.found);
            Some(HWND(finder.found as *mut core::ffi::c_void))
        } else {
            None
        }
    }
}

fn register_tray_popup_hwnd() {
    let _ = resolve_or_register_tray_popup_hwnd();
}

/// Reliably promotes a transient tray popup to the OS foreground even when opened from a
/// right-click on the Windows taskbar (`Shell_TrayWnd`), where plain `SetForegroundWindow` can
/// be blocked by Windows' foreground lock.
///
/// # Safety
/// `hwnd` must be a live Win32 window handle belonging to the current process.
unsafe fn force_foreground_popup(hwnd: HWND) {
    // SAFETY: Caller guarantees `hwnd` is live; `SetForegroundWindow` is tried first and we
    // only briefly attach input queues when a different thread owns the foreground window.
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
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetActiveWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

fn is_cursor_over_tray_menu() -> Option<bool> {
    let hwnd = resolve_or_register_tray_popup_hwnd()?;
    // SAFETY: Validates `hwnd` liveness and visibility before reading cursor and window rects.
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
            let shadow_pad = TRAY_SHADOW_MARGIN_PHYS.load(Ordering::Acquire).max(0);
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

fn configure_transient_popup_window(
    phys_anchor_x: i32,
    phys_anchor_y: i32,
    phys_visual_w: i32,
    phys_visual_h: i32,
    phys_shadow_margin: i32,
) {
    let Some(hwnd) = resolve_or_register_tray_popup_hwnd() else {
        return;
    };

    // SAFETY: `hwnd` was resolved and registered under `WindowRole::TrayMenu` after validating
    // process ownership and role exclusivity; disables DWM frame, clamps to monitor work area,
    // and promotes the popup to the foreground so Escape and outside-click dismissal work reliably.
    unsafe {
        suppress_dwm_frame_and_shadow(hwnd);

        let shadow_pad = phys_shadow_margin.max(0);
        TRAY_SHADOW_MARGIN_PHYS.store(shadow_pad, Ordering::Release);
        let (nc_w, nc_h) = non_client_size_delta(hwnd);
        let vis_w = phys_visual_w.max(120);
        let vis_h = phys_visual_h.max(80);
        let total_w = vis_w + shadow_pad * 2 + nc_w;
        let total_h = vis_h + shadow_pad * 2 + nc_h;

        let (vis_x, vis_y) = if let Some(work_area) =
            monitor_work_area_at(phys_anchor_x, phys_anchor_y)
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

fn configure_pin_sticker_window() {
    let self_pid = std::process::id();

    // SAFETY: Validates process ownership and queries `WINDOW_ROLES.is_reserved_for_other_role`
    // before applying idempotent DWM frame/border/rounding suppression to active pin-sticker windows.
    unsafe {
        let active = GetActiveWindow();
        if !active.0.is_null() {
            let raw = active.0 as usize;
            if !WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::PinSticker) {
                let mut pid: u32 = 0;
                GetWindowThreadProcessId(active, Some(&mut pid));
                if pid == self_pid
                    && !is_layered_window(active)
                    && is_substantial_visible_hwnd(active).is_some()
                {
                    WINDOW_ROLES.register_with_liveness(WindowRole::PinSticker, raw, is_hwnd_live);
                    suppress_dwm_frame_and_shadow(active);
                    return;
                }
            }
        }

        // Fallback when called from a non-focused spawn or with multiple concurrent stickers.
        struct StickerSuppressor {
            self_pid: u32,
        }

        unsafe extern "system" fn enum_stickers(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to stack-pinned `StickerSuppressor` for `EnumWindows`.
            let ctx = unsafe { &*(lparam.0 as *const StickerSuppressor) };
            let raw = hwnd.0 as usize;
            if WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::PinSticker) {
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
                WINDOW_ROLES.register_with_liveness(WindowRole::PinSticker, raw, is_hwnd_live);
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

fn is_cursor_over_own_window() -> Option<bool> {
    let hwnd = resolve_own_hwnd()?;
    // SAFETY: `hwnd` was validated by `IsWindow`; `GetCursorPos` and `GetWindowRect`
    // are read-only Win32 queries populating stack structs.
    unsafe {
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
            Some(point_inside_visual_rounded_rect(hwnd, &rect, pt.x, pt.y))
        } else {
            None
        }
    }
}

fn own_window_visual_rect() -> Option<ScreenRect> {
    let hwnd = resolve_own_hwnd()?;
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

fn own_window_visual_origin() -> Option<ScreenPoint> {
    let hwnd = resolve_own_hwnd()?;
    let shadow_pad = shadow_margin_for_hwnd(hwnd);
    let mut rect = RECT::default();
    // SAFETY: `hwnd` was validated by `IsWindow`; `GetWindowRect` populates `rect`.
    if unsafe { GetWindowRect(hwnd, &mut rect).is_ok() } {
        Some((rect.left + shadow_pad, rect.top + shadow_pad))
    } else {
        None
    }
}

fn move_own_window_visual_to(phys_visual_x: i32, phys_visual_y: i32) -> bool {
    let Some(hwnd) = resolve_own_hwnd() else {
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

fn apply_own_window_visual_bounds(
    phys_vis_x: i32,
    phys_vis_y: i32,
    phys_vis_w: i32,
    phys_vis_h: i32,
    topmost: Option<bool>,
) -> bool {
    let Some(hwnd) = resolve_own_hwnd() else {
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

fn flush_own_window_paint() {
    let Some(hwnd) = resolve_own_hwnd() else {
        return;
    };
    // SAFETY: `hwnd` was validated by `IsWindow`; triggers a synchronous `WM_PAINT` to present
    // the freshly resized swapchain immediately when no GPUI `App` borrow is held.
    unsafe {
        let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
    }
}

/// Computes the non-client border delta `(extra_w, extra_h)` between the outer window rect
/// and the GPUI client canvas rect so `SetWindowPos` always yields an exact client viewport.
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

fn predict_clamped_visual_origin(
    phys_visual_width: i32,
    phys_visual_height: i32,
    preferred_visual_origin: Option<ScreenPoint>,
    phys_edge_margin: i32,
) -> Option<ScreenPoint> {
    let hwnd = resolve_own_hwnd()?;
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

fn resize_own_window_clamped(
    phys_visual_width: i32,
    phys_visual_height: i32,
    preferred_visual_origin: Option<ScreenPoint>,
    phys_edge_margin: i32,
) -> Option<ScreenPoint> {
    let hwnd = resolve_own_hwnd()?;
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

fn set_own_window_topmost(topmost: bool) {
    let Some(hwnd) = resolve_own_hwnd() else {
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

fn bring_own_window_to_front(keep_topmost: bool) {
    let Some(hwnd) = resolve_own_hwnd() else {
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

fn activate_hover_preview_popup() {
    if !is_own_process_foreground() {
        return;
    }
    let cached = WINDOW_ROLES.get(WindowRole::HoverPreview);
    if cached == 0 || WINDOW_ROLES.is_reserved_for_other_role(cached, WindowRole::HoverPreview) {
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

fn restore_main_window_focus_from_hover_preview() {
    let preview_cached = WINDOW_ROLES.get(WindowRole::HoverPreview);
    if preview_cached == 0 {
        return;
    }
    let Some(main_hwnd) = resolve_own_hwnd() else {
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

fn hide_hover_preview_popup() {
    restore_main_window_focus_from_hover_preview();
    let cached = WINDOW_ROLES.get(WindowRole::HoverPreview);
    if cached == 0 {
        return;
    }
    if WINDOW_ROLES.is_reserved_for_other_role(cached, WindowRole::HoverPreview) {
        WINDOW_ROLES.unregister(WindowRole::HoverPreview);
        return;
    }
    let hwnd = HWND(cached as *mut core::ffi::c_void);
    // SAFETY: `IsWindow` validates the cached HWND before hiding it via `ShowWindow(SW_HIDE)`.
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        } else {
            WINDOW_ROLES.unregister(WindowRole::HoverPreview);
        }
    }
}

fn reset_hover_preview_popup_hwnd() {
    // Only clear the active role/config cache; retain any pending-destroy HWND entry in
    // `SUBCLASS_TABLE` until `WM_NCDESTROY` finishes propagating to GPUI.
    WINDOW_ROLES.unregister(WindowRole::HoverPreview);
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
    // SAFETY: Forwards the message to this preview HWND's original GPUI WNDPROC and cleans up on
    // `WM_NCDESTROY`.
    unsafe { forward_to_original_wndproc(hwnd, msg, wparam, lparam) }
}

fn is_cursor_over_hover_preview() -> Option<bool> {
    let cached = WINDOW_ROLES.get(WindowRole::HoverPreview);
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

fn resolve_hover_preview_hwnd() -> Option<HWND> {
    let cached = WINDOW_ROLES.get(WindowRole::HoverPreview);
    if cached != 0 {
        if !WINDOW_ROLES.is_reserved_for_other_role(cached, WindowRole::HoverPreview)
            && is_hwnd_live(cached)
        {
            return Some(HWND(cached as *mut core::ffi::c_void));
        }
        WINDOW_ROLES.unregister(WindowRole::HoverPreview);
    }

    let self_pid = std::process::id();

    // Fast path: if the freshly created preview window became active, register it immediately.
    // SAFETY: Read-only Win32 queries validating process ownership and role exclusivity.
    unsafe {
        let active = GetActiveWindow();
        if !active.0.is_null() {
            let raw = active.0 as usize;
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(active, Some(&mut pid));
            if pid == self_pid
                && !is_layered_window(active)
                && !WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::HoverPreview)
                && is_substantial_visible_hwnd(active).is_some()
            {
                WINDOW_ROLES.register(WindowRole::HoverPreview, raw);
                return Some(active);
            }
        }
    }

    struct Finder {
        self_pid: u32,
        found: usize,
    }

    unsafe extern "system" fn enum_find(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` points to the stack-pinned `Finder` for the duration of `EnumWindows`.
        let finder = unsafe { &mut *(lparam.0 as *mut Finder) };
        let raw = hwnd.0 as usize;
        if WINDOW_ROLES.is_reserved_for_other_role(raw, WindowRole::HoverPreview) {
            return BOOL(1);
        }
        let mut pid: u32 = 0;
        // SAFETY: `pid` is a valid stack mutable u32.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == finder.self_pid
            && !is_layered_window(hwnd)
            && is_substantial_visible_hwnd(hwnd).is_some()
        {
            finder.found = raw;
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut finder = Finder { self_pid, found: 0 };
    // SAFETY: `enum_find` runs synchronously while `finder` lives on the stack.
    let _ = unsafe { EnumWindows(Some(enum_find), LPARAM(&mut finder as *mut Finder as isize)) };
    if finder.found != 0 {
        WINDOW_ROLES.register(WindowRole::HoverPreview, finder.found);
        Some(HWND(finder.found as *mut core::ffi::c_void))
    } else {
        None
    }
}

fn register_hover_preview_hwnd() {
    let _ = resolve_hover_preview_hwnd();
}

fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
    let Some(preview_hwnd) = resolve_hover_preview_hwnd() else {
        return true;
    };
    let Some((main_l, main_t, main_r, main_b)) = own_window_visual_rect() else {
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
    // installs `preview_passthrough_wndproc` (card-exact `HTTRANSPARENT`), and positions
    // beside the main panel with `SWP_NOACTIVATE`.
    unsafe {
        let preview_raw = preview_hwnd.0 as usize;
        if CONFIGURED_PREVIEW_HWND.load(Ordering::Acquire) != preview_raw {
            suppress_dwm_frame_and_shadow(preview_hwnd);
            let cur_ex = GetWindowLongPtrW(preview_hwnd, GWL_EXSTYLE);
            let desired_ex =
                (cur_ex & !(WS_EX_TRANSPARENT.0 as isize) & !(WS_EX_NOACTIVATE.0 as isize))
                    | (WS_EX_TOOLWINDOW.0 as isize);
            if desired_ex != cur_ex {
                let _ = SetWindowLongPtrW(preview_hwnd, GWL_EXSTYLE, desired_ex);
            }
            install_wndproc_subclass(
                preview_hwnd,
                preview_passthrough_wndproc as *const () as usize as isize,
            );
            CONFIGURED_PREVIEW_HWND.store(preview_raw, Ordering::Release);
        }

        let main_hwnd = resolve_own_hwnd().unwrap_or(preview_hwnd);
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

fn begin_window_resize(edge: WindowResizeEdge) {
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
    let Some(hwnd) = resolve_own_hwnd() else {
        return;
    };
    // SAFETY: `hwnd` was validated by `resolve_own_hwnd`; `GetCursorPos` reads the cursor;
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
    use super::*;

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
        // Exterior corner pixel outside the 14px corner arc passes through.
        assert!(!point_inside_preview_card_rect(&rect, 120, 210));
    }

    #[test]
    fn capture_protection_maps_affinity_and_remembers_desired_state_without_window() {
        assert_eq!(
            display_affinity_for_capture_protection(true),
            WDA_EXCLUDEFROMCAPTURE
        );
        assert_eq!(display_affinity_for_capture_protection(false), WDA_NONE);

        // In headless unit tests without a GUI HWND, setting protection remembers desired state
        // cleanly and returns `false` without panicking.
        reset_own_window_hwnd();
        assert!(!WindowsBackend::set_own_window_capture_protection(true));
        assert!(DESIRED_CAPTURE_PROTECTION.load(Ordering::Acquire));
        assert!(!WindowsBackend::set_own_window_capture_protection(false));
        assert!(!DESIRED_CAPTURE_PROTECTION.load(Ordering::Acquire));
    }

    #[test]
    fn subclass_table_tracks_multiple_hwnds_prevents_nesting_and_retires_on_ncdestroy() {
        let mut table = SubclassTable::default();
        let our_procs = [0x1000_isize, 0x2000_isize];
        let gpui_proc_a = 0x5000_isize;
        let gpui_proc_b = 0x6000_isize;

        // First main HWND can be subclassed once; duplicate or self-proc installs are rejected.
        assert!(table.can_install(0x101, gpui_proc_a, &our_procs));
        assert!(table.insert(0x101, gpui_proc_a));
        assert!(!table.can_install(0x101, gpui_proc_a, &our_procs));
        assert!(!table.can_install(0x101, our_procs[0], &our_procs));
        assert!(!table.can_install(0x101, our_procs[1], &our_procs));
        assert!(!table.insert(0x101, gpui_proc_b));

        // A second concurrently live HWND (e.g. reopened panel before old HWND finishes async
        // DestroyWindow, or a hover preview popup) keeps its own independent forwarding entry.
        assert!(table.can_install(0x202, gpui_proc_b, &our_procs));
        assert!(table.insert(0x202, gpui_proc_b));
        assert_eq!(table.lookup_orig_wndproc(0x101), Some(gpui_proc_a));
        assert_eq!(table.lookup_orig_wndproc(0x202), Some(gpui_proc_b));

        // Unregistering role bindings never drops pending-destroy forwarding entries.
        reset_own_window_hwnd();
        reset_hover_preview_popup_hwnd();
        assert_eq!(table.lookup_orig_wndproc(0x101), Some(gpui_proc_a));
        assert_eq!(table.lookup_orig_wndproc(0x202), Some(gpui_proc_b));

        // Only `WM_NCDESTROY` retires an HWND entry, after which handle reuse is cleanly allowed.
        let retired = table.remove_on_ncdestroy(0x101);
        assert_eq!(retired, Some(gpui_proc_a));
        assert_eq!(table.lookup_orig_wndproc(0x101), None);
        assert_eq!(table.lookup_orig_wndproc(0x202), Some(gpui_proc_b));
        assert!(table.can_install(0x101, gpui_proc_a, &our_procs));
    }
}
