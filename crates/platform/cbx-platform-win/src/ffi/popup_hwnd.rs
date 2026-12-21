//! Win32 explicitly bound transient popup and hover-preview HWND registration, positioning,
//! transparent shadow hit-test subclassing, and cursor hit-test helpers.

/// Resolves whether a transient popup window must be excluded from OS screen capture.
///
/// Always honors explicit caller exclusion (such as the color-loupe magnifier) and additionally
/// inherits the global privacy screen-capture protection switch so context menus and tray popups
/// never leak secrets during screen sharing.
pub(crate) const fn effective_popup_capture_exclusion(
    explicit_exclude: bool,
    global_hide_from_capture: bool,
) -> bool {
    explicit_exclude || global_hide_from_capture
}

#[cfg(target_os = "windows")]
mod imp {
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    use crate::ffi::subclass_table::global_subclass_chain_table;
    use cbx_model::{
        HoverPopupPlacement, NativeWindowHandle, RoundedBox, WindowRole,
        compute_transient_popup_origin,
    };
    use cbx_platform_shared::{
        global_window_chrome, global_window_roles, main_window_interactive_box,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST, IsWindow,
        IsWindowVisible, MA_NOACTIVATE, SW_HIDE, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_MOUSEACTIVATE, WM_NCHITTEST,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };

    use super::super::win32_hwnd::{
        ThreadInputAttachGuard, apply_capture_protection_to_hwnd,
        compute_visual_rect_for_main_hwnd, corner_radius_for_hwnd, forward_to_original_wndproc,
        install_wndproc_subclass, is_hwnd_live, is_no_activate_click_mode,
        monitor_work_area_at_point, monitor_work_area_for_window, non_client_size_delta,
        resize_hit_slop_for_hwnd, resolve_registered_main_hwnd, shadow_margin_for_hwnd,
        suppress_dwm_frame_and_shadow,
    };

    /// Per-window transient popup configuration. A process-wide flag used to let one popup's
    /// `activate` and shadow settings leak into every other popup's window procedure.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct TransientPopupConfig {
        pub(crate) no_activate: bool,
        pub(crate) shadow_margin_phys: i32,
    }

    static TRANSIENT_POPUP_CONFIGS: OnceLock<
        Mutex<std::collections::HashMap<usize, TransientPopupConfig>>,
    > = OnceLock::new();

    fn transient_popup_configs()
    -> &'static Mutex<std::collections::HashMap<usize, TransientPopupConfig>> {
        TRANSIENT_POPUP_CONFIGS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
    }

    /// Records the activation and shadow configuration of the popup window `hwnd`.
    pub(crate) fn set_transient_popup_config(hwnd: usize, config: TransientPopupConfig) {
        if let Ok(mut configs) = transient_popup_configs().lock() {
            configs.insert(hwnd, config);
        }
    }

    /// Forgets the configuration of `hwnd` when its popup role is unbound.
    pub(crate) fn clear_transient_popup_config(hwnd: usize) {
        if let Ok(mut configs) = transient_popup_configs().lock() {
            configs.remove(&hwnd);
        }
    }

    fn transient_popup_config(hwnd: usize) -> Option<TransientPopupConfig> {
        transient_popup_configs()
            .lock()
            .ok()
            .and_then(|configs| configs.get(&hwnd).copied())
    }

    /// Returns whether a click on the popup window `hwnd` must not activate it. Only the
    /// window's own configuration applies; another popup's setting is never consulted.
    pub(crate) fn transient_popup_requests_no_activate(hwnd: usize) -> bool {
        transient_popup_config(hwnd).is_some_and(|config| config.no_activate)
            || is_no_activate_click_mode()
    }

    unsafe extern "system" fn transient_popup_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_ERASEBKGND {
            return LRESULT(1);
        }
        if msg == WM_MOUSEACTIVATE && transient_popup_requests_no_activate(hwnd.0 as usize) {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        if msg == WM_NCHITTEST {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            if let Some(hit) = global_window_chrome().is_point_in_transient_popup_hit_rects(sx, sy)
                && !hit
            {
                return LRESULT(HTTRANSPARENT as isize);
            }
        }
        // SAFETY: Forwards the message to the original toolkit `WNDPROC` and retires on `WM_NCDESTROY`.
        unsafe { forward_to_original_wndproc(hwnd, msg, wparam, lparam) }
    }

    static CONFIGURED_PREVIEW_HWND: AtomicUsize = AtomicUsize::new(0);
    static PREVIEW_CARD_REL_L: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_REL_T: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_REL_R: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_REL_B: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_RADIUS_PHYS: AtomicI32 = AtomicI32::new(10);

    fn resolve_bound_transient_popup_hwnd() -> Option<HWND> {
        let roles = global_window_roles();
        let raw = roles.active_transient_popup();
        if raw == 0 {
            return None;
        }
        if is_hwnd_live(raw) {
            Some(HWND(raw as *mut core::ffi::c_void))
        } else {
            roles.unregister_handle(raw);
            None
        }
    }

    fn resolve_bound_hover_preview_hwnd() -> Option<HWND> {
        let roles = global_window_roles();
        let raw = roles.get(WindowRole::HoverPreview);
        if raw == 0 {
            return None;
        }
        if is_hwnd_live(raw) {
            Some(HWND(raw as *mut core::ffi::c_void))
        } else {
            let _ = roles.unbind_role(WindowRole::HoverPreview, Some(raw));
            None
        }
    }

    unsafe fn configure_hover_preview_chrome_once(preview_hwnd: HWND) {
        let preview_raw = preview_hwnd.0 as usize;
        let wrapper_addr = preview_passthrough_wndproc as *const () as usize as isize;
        global_subclass_chain_table().register_wrapper_proc(wrapper_addr);
        if CONFIGURED_PREVIEW_HWND.load(Ordering::Acquire) != preview_raw {
            // SAFETY: Caller verified `preview_hwnd` is live; suppresses DWM non-client frame,
            // enforces `WS_EX_TOOLWINDOW`, and installs `preview_passthrough_wndproc` once.
            unsafe {
                suppress_dwm_frame_and_shadow(preview_hwnd);
                let cur_ex = GetWindowLongPtrW(preview_hwnd, GWL_EXSTYLE);
                let desired_ex =
                    (cur_ex & !(WS_EX_TRANSPARENT.0 as isize) & !(WS_EX_NOACTIVATE.0 as isize))
                        | (WS_EX_TOOLWINDOW.0 as isize);
                if desired_ex != cur_ex {
                    let _ = SetWindowLongPtrW(preview_hwnd, GWL_EXSTYLE, desired_ex);
                }
                install_wndproc_subclass(preview_hwnd, wrapper_addr);
            }
            CONFIGURED_PREVIEW_HWND.store(preview_raw, Ordering::Release);
        }
        let _ = apply_capture_protection_to_hwnd(
            preview_hwnd,
            global_window_chrome().desired_capture_protection(),
        );
    }

    pub(crate) fn bind_popup_window_role(role: WindowRole, handle: NativeWindowHandle) {
        let NativeWindowHandle::Win32Hwnd(nz) = handle else {
            return;
        };
        if role != WindowRole::HoverPreview && !role.is_transient_popup() {
            return;
        }
        let raw = nz.get() as usize;
        global_window_roles().register(role, raw);
        if !is_hwnd_live(raw) {
            return;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        if role == WindowRole::HoverPreview {
            // SAFETY: `hwnd` was validated by `is_hwnd_live(raw)`.
            unsafe {
                configure_hover_preview_chrome_once(hwnd);
            }
        } else {
            let wrapper_addr = transient_popup_wndproc as *const () as usize as isize;
            // SAFETY: `hwnd` was validated by `is_hwnd_live(raw)`.
            unsafe {
                suppress_dwm_frame_and_shadow(hwnd);
                install_wndproc_subclass(hwnd, wrapper_addr);
                if global_window_chrome().desired_capture_protection() {
                    let _ = apply_capture_protection_to_hwnd(hwnd, true);
                }
            }
        }
    }

    pub(crate) fn unbind_popup_window_role(role: WindowRole, expected: Option<NativeWindowHandle>) {
        let exp_raw = match expected {
            None => None,
            Some(NativeWindowHandle::Win32Hwnd(nz)) => Some(nz.get() as usize),
            Some(_) => return,
        };
        let roles = global_window_roles();
        if !roles.unbind_role(role, exp_raw) {
            return;
        }
        if let Some(raw) = exp_raw {
            clear_transient_popup_config(raw);
        }
        // Keep pending-destroy HWND entries in `global_subclass_chain_table()` until
        // `WM_NCDESTROY` finishes propagating to GPUI.
        if role == WindowRole::HoverPreview {
            global_window_chrome().set_hover_card_rect_phys(None);
            CONFIGURED_PREVIEW_HWND.store(0, Ordering::Release);
        } else if role.is_transient_popup() && roles.active_transient_popup() == 0 {
            global_window_chrome().set_tray_shadow_margin_phys(0);
            global_window_chrome().set_transient_popup_hit_rects_phys(None);
        }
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
        let Some(hwnd) = resolve_bound_transient_popup_hwnd() else {
            return;
        };

        // SAFETY: `hwnd` is an explicitly bound live transient popup window; disables DWM frame,
        // clamps to monitor work area, and promotes the popup to the foreground.
        unsafe {
            set_transient_popup_config(
                hwnd.0 as usize,
                TransientPopupConfig {
                    no_activate: false,
                    shadow_margin_phys: phys_shadow_margin.max(0),
                },
            );
            global_window_chrome().set_transient_popup_hit_rects_phys(None);
            suppress_dwm_frame_and_shadow(hwnd);
            let wrapper_addr = transient_popup_wndproc as *const () as usize as isize;
            install_wndproc_subclass(hwnd, wrapper_addr);
            if global_window_chrome().desired_capture_protection() {
                let _ = apply_capture_protection_to_hwnd(hwnd, true);
            }

            let shadow_pad = phys_shadow_margin.max(0);
            global_window_chrome().set_tray_shadow_margin_phys(shadow_pad);
            let (nc_w, nc_h) = non_client_size_delta(hwnd);
            let vis_w = phys_visual_w.max(120);
            let vis_h = phys_visual_h.max(80);
            let total_w = vis_w + shadow_pad * 2 + nc_w;
            let total_h = vis_h + shadow_pad * 2 + nc_h;

            let (vis_x, vis_y) =
                if let Some(work_area) = monitor_work_area_at_point(phys_anchor_x, phys_anchor_y) {
                    compute_transient_popup_origin(
                        phys_anchor_x,
                        phys_anchor_y,
                        vis_w,
                        vis_h,
                        work_area,
                        8,
                    )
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

    pub(crate) fn place_transient_popup_exact(
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
        activate: bool,
        exclude_from_capture: bool,
    ) -> bool {
        let Some(hwnd) = resolve_bound_transient_popup_hwnd() else {
            return false;
        };

        // SAFETY: `hwnd` is an explicitly bound live transient popup window; suppresses DWM chrome,
        // applies optional capture exclusion, and positions at exact physical screen coordinates.
        unsafe {
            set_transient_popup_config(
                hwnd.0 as usize,
                TransientPopupConfig {
                    no_activate: !activate,
                    shadow_margin_phys: phys_shadow_margin.max(0),
                },
            );
            suppress_dwm_frame_and_shadow(hwnd);
            let wrapper_addr = transient_popup_wndproc as *const () as usize as isize;
            install_wndproc_subclass(hwnd, wrapper_addr);
            let effective_exclude = super::effective_popup_capture_exclusion(
                exclude_from_capture,
                global_window_chrome().desired_capture_protection(),
            );
            let excluded = if effective_exclude {
                apply_capture_protection_to_hwnd(hwnd, true)
            } else {
                let _ = apply_capture_protection_to_hwnd(hwnd, false);
                false
            };

            let shadow_pad = phys_shadow_margin.max(0);
            global_window_chrome().set_tray_shadow_margin_phys(shadow_pad);
            let (nc_w, nc_h) = non_client_size_delta(hwnd);
            let vis_w = phys_visual_w.max(64);
            let vis_h = phys_visual_h.max(64);
            let total_w = vis_w + shadow_pad * 2 + nc_w;
            let total_h = vis_h + shadow_pad * 2 + nc_h;
            let flags = if activate {
                SWP_NOOWNERZORDER
            } else {
                SWP_NOOWNERZORDER | SWP_NOACTIVATE
            };

            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                phys_vis_x - shadow_pad,
                phys_vis_y - shadow_pad,
                total_w,
                total_h,
                flags,
            );
            if activate {
                force_foreground_popup(hwnd);
            }
            excluded
        }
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
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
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
        let Some(preview_hwnd) = resolve_bound_hover_preview_hwnd() else {
            return true;
        };
        let Some(registered_main_hwnd) = resolve_registered_main_hwnd() else {
            return true;
        };
        let Some((main_l, main_t, main_r, main_b)) =
            compute_visual_rect_for_main_hwnd(registered_main_hwnd)
        else {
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

        // SAFETY: `preview_hwnd` was validated by `is_hwnd_live`; disables DWM frame once per HWND,
        // installs `preview_passthrough_wndproc`, and positions beside the main panel with `SWP_NOACTIVATE`.
        unsafe {
            configure_hover_preview_chrome_once(preview_hwnd);

            let pad_y = (canvas_h - card_h).max(0) / 2;
            let (vis_x, vis_y, on_left) = if let Some((wl, wt, wr, wb)) =
                monitor_work_area_for_window(registered_main_hwnd)
            {
                let fits_left = main_l - gap - card_w >= wl + 4;
                let fits_right = main_r + gap + card_w <= wr - 4;
                let on_left = fits_left || !fits_right;
                let x = if on_left {
                    main_l - gap - canvas_w
                } else {
                    main_r + gap
                };
                let anchor_y = placement.phys_row_center_y.clamp(main_t, main_b);
                let min_vis_y = wt + 6 - pad_y;
                let max_vis_y = (wb - 6 - pad_y - card_h).max(min_vis_y);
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

    pub(crate) fn activate_hover_preview_popup(own_process_foreground: bool) {
        if !own_process_foreground {
            return;
        }
        let Some(hwnd) = resolve_bound_hover_preview_hwnd() else {
            return;
        };
        // SAFETY: `hwnd` was validated by `resolve_bound_hover_preview_hwnd`; activates the
        // visible same-process popup in-place without changing its bounds or Z-order.
        unsafe {
            if IsWindowVisible(hwnd).as_bool() && GetForegroundWindow() != hwnd {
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
        if let Some(hwnd) = resolve_bound_hover_preview_hwnd() {
            // SAFETY: `hwnd` was validated by `resolve_bound_hover_preview_hwnd`.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    pub(crate) fn is_cursor_over_main_window() -> Option<bool> {
        let hwnd = resolve_registered_main_hwnd()?;
        let margin = shadow_margin_for_hwnd(hwnd);
        let radius = corner_radius_for_hwnd(hwnd);
        let slop = resize_hit_slop_for_hwnd(hwnd);
        // SAFETY: `hwnd` was validated by `IsWindow`; `GetCursorPos` and `GetWindowRect`
        // are read-only Win32 queries populating stack structs.
        unsafe {
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            if GetCursorPos(&mut pt).is_ok() && GetWindowRect(hwnd, &mut rect).is_ok() {
                let visual_rect = (
                    rect.left + margin,
                    rect.top + margin,
                    rect.right - margin,
                    rect.bottom - margin,
                );
                let hit = main_window_interactive_box(visual_rect, radius, slop)
                    .contains_point(pt.x, pt.y, true);
                Some(hit)
            } else {
                None
            }
        }
    }

    pub(crate) fn is_cursor_over_hover_preview() -> Option<bool> {
        let Some(hwnd) = resolve_bound_hover_preview_hwnd() else {
            return Some(false);
        };
        // SAFETY: Validates `hwnd` visibility before querying cursor and window rects.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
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
        let hwnd = resolve_bound_transient_popup_hwnd()?;
        // SAFETY: Validates `hwnd` visibility before reading cursor and window rects.
        unsafe {
            if !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let mut pt = POINT::default();
            let mut rect = RECT::default();
            if GetCursorPos(&mut pt).is_ok() {
                if let Some(hit) =
                    global_window_chrome().is_point_in_transient_popup_hit_rects(pt.x, pt.y)
                {
                    return Some(hit);
                }
                if GetWindowRect(hwnd, &mut rect).is_ok() {
                    // Use this window's own shadow margin; another popup's value must not
                    // shrink or enlarge the hit-tested visual rectangle.
                    let shadow_pad = transient_popup_config(hwnd.0 as usize)
                        .map(|config| config.shadow_margin_phys)
                        .unwrap_or_else(|| global_window_chrome().tray_shadow_margin_phys())
                        .max(0);
                    let (nc_w, nc_h) = non_client_size_delta(hwnd);
                    let left = rect.left + shadow_pad;
                    let top = rect.top + shadow_pad;
                    let right = rect.right - shadow_pad - nc_w;
                    let bottom = rect.bottom - shadow_pad - nc_h;
                    return Some(pt.x >= left && pt.x < right && pt.y >= top && pt.y < bottom);
                }
            }
            None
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
        fn cas_popup_unbind_preserves_superseded_popup_chrome_and_clears_matching_role() {
            let wrapper_addr = preview_passthrough_wndproc as *const () as usize as isize;
            global_subclass_chain_table().register_wrapper_proc(wrapper_addr);

            let Some(old_ctx) = NativeWindowHandle::from_win32_isize(0x3101) else {
                return;
            };
            let Some(new_ctx) = NativeWindowHandle::from_win32_isize(0x3102) else {
                return;
            };
            bind_popup_window_role(WindowRole::ContextPopup, old_ctx);
            global_window_chrome().set_tray_shadow_margin_phys(24);

            // Superseding `old_ctx` with `new_ctx`, then running delayed teardown for `old_ctx`,
            // must NOT wipe `new_ctx` or reset `tray_shadow_margin_phys`.
            bind_popup_window_role(WindowRole::ContextPopup, new_ctx);
            unbind_popup_window_role(WindowRole::ContextPopup, Some(old_ctx));
            assert_eq!(global_window_roles().get(WindowRole::ContextPopup), 0x3102);
            assert_eq!(global_window_chrome().tray_shadow_margin_phys(), 24);

            unbind_popup_window_role(WindowRole::ContextPopup, Some(new_ctx));
            assert_eq!(global_window_roles().get(WindowRole::ContextPopup), 0);
            assert_eq!(global_window_chrome().tray_shadow_margin_phys(), 0);

            let Some(prev_h) = NativeWindowHandle::from_win32_isize(0x4101) else {
                return;
            };
            bind_popup_window_role(WindowRole::HoverPreview, prev_h);
            unbind_popup_window_role(WindowRole::HoverPreview, Some(prev_h));
            assert_eq!(global_window_roles().get(WindowRole::HoverPreview), 0);
            assert_eq!(global_window_chrome().hover_card_rect_phys(), None);
        }

        #[test]
        fn counterexample_transient_popup_activation_and_shadow_config_are_per_window() {
            // Two live popups: a non-activating context popup with a 6px shadow and an
            // activating tray menu with a 24px shadow. The old process-wide flag made the last
            // configured popup decide activation for both.
            set_transient_popup_config(
                0x5001,
                TransientPopupConfig {
                    no_activate: true,
                    shadow_margin_phys: 6,
                },
            );
            set_transient_popup_config(
                0x5002,
                TransientPopupConfig {
                    no_activate: false,
                    shadow_margin_phys: 24,
                },
            );
            assert!(transient_popup_requests_no_activate(0x5001));
            assert!(
                !transient_popup_requests_no_activate(0x5002),
                "a non-activating popup must not deactivate its activating sibling"
            );
            assert_eq!(
                transient_popup_config(0x5001).map(|c| c.shadow_margin_phys),
                Some(6)
            );
            assert_eq!(
                transient_popup_config(0x5002).map(|c| c.shadow_margin_phys),
                Some(24)
            );
            assert_eq!(transient_popup_config(0x5003), None);

            // Unbinding one popup forgets only its own configuration.
            clear_transient_popup_config(0x5001);
            assert_eq!(transient_popup_config(0x5001), None);
            assert_eq!(
                transient_popup_config(0x5002).map(|c| c.no_activate),
                Some(false)
            );
            clear_transient_popup_config(0x5002);
        }

        #[test]
        fn counterexample_global_capture_protection_shields_context_popup_even_without_explicit_flag()
         {
            assert!(super::super::effective_popup_capture_exclusion(false, true));
            assert!(super::super::effective_popup_capture_exclusion(true, false));
            assert!(super::super::effective_popup_capture_exclusion(true, true));
            assert!(!super::super::effective_popup_capture_exclusion(
                false, false
            ));
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) use imp::*;
