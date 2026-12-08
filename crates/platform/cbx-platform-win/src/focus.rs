//! Windows Win32 foreground focus tracking, UAC target elevation probing, native text caret
//! discovery, fullscreen app detection, and hover-preview / custom tray popup coordination.

use cbx_model::{
    ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, ScreenRect,
};
use cbx_platform_shared::WindowFocusBackend;

/// Windows native implementation of [`WindowFocusBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinWindowFocusBackend;

impl WinWindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod foreground {
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::OnceLock;

    use cbx_model::{
        ActiveWindowInfo, ForegroundWindowToken, PlatformError, ScreenRect, WindowRole,
        global_window_roles,
    };
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, POINT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::Shell::{
        QUERY_USER_NOTIFICATION_STATE, QUNS_BUSY, QUNS_PRESENTATION_MODE,
        QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow,
    };
    use windows::core::{BOOL, PWSTR};

    use crate::ffi::win32_hwnd::{
        OwnedHandle, ThreadInputAttachGuard, is_layered_window, is_substantial_visible_hwnd,
        register_main_hwnd,
    };

    fn read_window_title(hwnd: HWND) -> Option<String> {
        const MAX_TITLE_UNITS: usize = 512;
        // SAFETY: `GetWindowTextLengthW` is a read-only query that does not send `WM_GETTEXT`
        // across process boundaries, avoiding cross-process deadlocks.
        let raw_len = unsafe { GetWindowTextLengthW(hwnd) };
        if raw_len <= 0 {
            return None;
        }
        let cap = (raw_len as usize).min(MAX_TITLE_UNITS) + 1;
        let mut buf = vec![0u16; cap];
        // SAFETY: `buf` has space for `cap` UTF-16 code units including the trailing NUL.
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return None;
        }
        let title = String::from_utf16_lossy(&buf[..copied as usize]);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    }

    fn is_fullscreen_notification_state(state: QUERY_USER_NOTIFICATION_STATE) -> bool {
        state == QUNS_BUSY
            || state == QUNS_RUNNING_D3D_FULL_SCREEN
            || state == QUNS_PRESENTATION_MODE
    }

    pub(super) fn is_fullscreen_app_active() -> bool {
        // SAFETY: `SHQueryUserNotificationState` is a read-only Windows Shell query returning
        // whether a fullscreen D3D app, presentation, or busy fullscreen mode is active.
        let Ok(state) = (unsafe { SHQueryUserNotificationState() }) else {
            return false;
        };
        is_fullscreen_notification_state(state)
    }

    pub(super) fn query_active_window_info() -> ActiveWindowInfo {
        // SAFETY: `GetForegroundWindow` returns the current foreground HWND or null.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return ActiveWindowInfo::default();
        }

        let window_title = read_window_title(hwnd);

        let mut pid: u32 = 0;
        // SAFETY: `hwnd` is a valid foreground handle and `pid` is a mutable stack u32.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid == 0 {
            return ActiveWindowInfo {
                app_name: None,
                app_id: None,
                window_title,
            };
        }

        // SAFETY: Requests read-only limited process information for `pid`; closed via `OwnedHandle`.
        let Some(proc_handle) =
            (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
                .ok()
                .and_then(OwnedHandle::from_raw)
        else {
            return ActiveWindowInfo {
                app_name: None,
                app_id: None,
                window_title,
            };
        };

        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: `proc_handle` is an open process handle and `buf` is a writable UTF-16 buffer of `len`.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                proc_handle.as_raw(),
                PROCESS_NAME_WIN32,
                PWSTR::from_raw(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
        };
        drop(proc_handle);

        if !ok || len == 0 {
            return ActiveWindowInfo {
                app_name: None,
                app_id: None,
                window_title,
            };
        }

        let exe_path = String::from_utf16_lossy(&buf[..len as usize]);
        let app_name = Path::new(&exe_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned);

        ActiveWindowInfo {
            app_name,
            app_id: Some(exe_path),
            window_title,
        }
    }

    pub(super) fn capture_foreground_window() -> Option<ForegroundWindowToken> {
        // SAFETY: `GetForegroundWindow` safely returns the current foreground HWND.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            None
        } else {
            Some(ForegroundWindowToken(hwnd.0 as isize))
        }
    }

    pub(super) fn restore_foreground_window(
        token: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        let hwnd = HWND(token.0 as *mut core::ffi::c_void);
        if hwnd.0.is_null() {
            return Err(PlatformError::Window("invalid null HWND token".to_owned()));
        }

        // SAFETY: Validates window liveness, restores minimized windows, attempts direct foreground
        // activation first, and falls back to an RAII-guarded `AttachThreadInput` handoff if blocked
        // by Windows foreground lock.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return Err(PlatformError::Window(
                    "target foreground window no longer exists".to_owned(),
                ));
            }
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd).as_bool() || GetForegroundWindow() == hwnd {
                return Ok(());
            }

            let cur_tid = GetCurrentThreadId();
            let fg = GetForegroundWindow();
            let fg_tid = if fg.0.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, None)
            };
            let _fg_attach = ThreadInputAttachGuard::try_attach(cur_tid, fg_tid);
            let _ = BringWindowToTop(hwnd);
            if SetForegroundWindow(hwnd).as_bool() || GetForegroundWindow() == hwnd {
                Ok(())
            } else {
                Err(PlatformError::Window(
                    "SetForegroundWindow returned false".to_owned(),
                ))
            }
        }
    }

    pub(super) fn is_foreground_window(token: ForegroundWindowToken) -> bool {
        if token.0 == 0 {
            return false;
        }
        // SAFETY: `GetForegroundWindow` is a read-only Win32 query returning the current foreground HWND.
        let fg = unsafe { GetForegroundWindow() };
        !fg.0.is_null() && (fg.0 as isize) == token.0
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum TargetElevationProbe {
        Elevated,
        NotElevated,
        AccessDenied,
        Unavailable,
    }

    const fn should_block_for_uac_elevation(
        self_elevated: Option<bool>,
        target_probe: TargetElevationProbe,
    ) -> bool {
        match self_elevated {
            Some(false) => matches!(
                target_probe,
                TargetElevationProbe::Elevated | TargetElevationProbe::AccessDenied
            ),
            Some(true) | None => false,
        }
    }

    fn query_token_elevation(token_handle: HANDLE) -> Option<bool> {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut returned_len: u32 = 0;
        let buf_len = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
        // SAFETY: `token_handle` is an open `TOKEN_QUERY` handle; `elevation` is a writable stack
        // `TOKEN_ELEVATION` whose exact byte size is passed in `buf_len`.
        let ok = unsafe {
            GetTokenInformation(
                token_handle,
                TokenElevation,
                Some((&mut elevation as *mut TOKEN_ELEVATION).cast()),
                buf_len,
                &mut returned_len,
            )
            .is_ok()
        };
        if ok && (returned_len as usize) >= std::mem::size_of::<TOKEN_ELEVATION>() {
            Some(elevation.TokenIsElevated != 0)
        } else {
            None
        }
    }

    fn current_process_is_elevated() -> Option<bool> {
        static SELF_ELEVATED: OnceLock<Option<bool>> = OnceLock::new();
        *SELF_ELEVATED.get_or_init(|| {
            let mut raw_token = HANDLE::default();
            // SAFETY: `GetCurrentProcess()` returns the current process pseudo-handle (never closed);
            // on success `raw_token` is an owned token handle immediately wrapped in `OwnedHandle`.
            if unsafe {
                OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token).is_err()
            } {
                return None;
            }
            let token = OwnedHandle::from_raw(raw_token)?;
            query_token_elevation(token.as_raw())
        })
    }

    fn probe_process_elevation(pid: u32) -> TargetElevationProbe {
        if pid == 0 {
            return TargetElevationProbe::Unavailable;
        }

        // SAFETY: Requests read-only limited process access for `pid`; handle is closed via `OwnedHandle`.
        let proc_handle =
            match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
                Ok(h) => match OwnedHandle::from_raw(h) {
                    Some(owned) => owned,
                    None => return TargetElevationProbe::Unavailable,
                },
                Err(err) => {
                    return if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                        TargetElevationProbe::AccessDenied
                    } else {
                        TargetElevationProbe::Unavailable
                    };
                }
            };

        let mut raw_token = HANDLE::default();
        // SAFETY: `proc_handle` is a live process handle opened with `PROCESS_QUERY_LIMITED_INFORMATION`;
        // on success `raw_token` is owned and unconditionally closed via `OwnedHandle`.
        if let Err(err) =
            unsafe { OpenProcessToken(proc_handle.as_raw(), TOKEN_QUERY, &mut raw_token) }
        {
            return if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                TargetElevationProbe::AccessDenied
            } else {
                TargetElevationProbe::Unavailable
            };
        }

        let Some(token) = OwnedHandle::from_raw(raw_token) else {
            return TargetElevationProbe::Unavailable;
        };
        match query_token_elevation(token.as_raw()) {
            Some(true) => TargetElevationProbe::Elevated,
            Some(false) => TargetElevationProbe::NotElevated,
            None => TargetElevationProbe::Unavailable,
        }
    }

    pub(super) fn is_foreground_target_elevated(token: ForegroundWindowToken) -> bool {
        if token.0 == 0 {
            return false;
        }
        let hwnd = HWND(token.0 as *mut core::ffi::c_void);
        // SAFETY: `IsWindow` and `GetWindowThreadProcessId` are read-only Win32 queries on `hwnd`.
        let pid = unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return false;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            pid
        };
        if pid == 0 || pid == std::process::id() {
            return false;
        }

        let self_elevated = current_process_is_elevated();
        if self_elevated != Some(false) {
            return false;
        }

        let target_probe = probe_process_elevation(pid);
        should_block_for_uac_elevation(self_elevated, target_probe)
    }

    pub(super) fn is_own_process_foreground() -> bool {
        let roles = global_window_roles();
        // SAFETY: `GetForegroundWindow` and `GetWindowThreadProcessId` are read-only Win32 queries.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return false;
            }
            let raw = hwnd.0 as usize;
            if matches!(
                roles.role_of(raw),
                Some(WindowRole::PinSticker | WindowRole::FreezeCurtain)
            ) {
                return false;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            let is_own = pid == std::process::id();
            if is_own
                && roles.get(WindowRole::Main) == 0
                && !roles.is_reserved_for_other_role(raw, WindowRole::Main)
                && !is_layered_window(hwnd)
                && is_substantial_visible_hwnd(hwnd).is_some()
            {
                register_main_hwnd(raw);
            }
            is_own
        }
    }

    pub(super) fn list_running_desktop_apps() -> Vec<String> {
        struct Collector {
            self_pid: u32,
            names: BTreeSet<String>,
        }

        unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to the stack-pinned `Collector` for the duration of `EnumWindows`.
            let collector = unsafe { &mut *(lparam.0 as *mut Collector) };
            // SAFETY: `IsWindowVisible` is a read-only query on `hwnd`.
            if !unsafe { IsWindowVisible(hwnd).as_bool() } {
                return BOOL(1);
            }
            let mut pid: u32 = 0;
            // SAFETY: `pid` is a valid stack mutable u32.
            unsafe {
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
            }
            if pid == 0 || pid == collector.self_pid {
                return BOOL(1);
            }
            // SAFETY: Request limited read-only query access to inspect executable name.
            let Some(proc_handle) =
                (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
                    .ok()
                    .and_then(OwnedHandle::from_raw)
            else {
                return BOOL(1);
            };
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            // SAFETY: `proc_handle` is open and `buf` holds `len` writable UTF-16 code units.
            let ok = unsafe {
                QueryFullProcessImageNameW(
                    proc_handle.as_raw(),
                    PROCESS_NAME_WIN32,
                    PWSTR::from_raw(buf.as_mut_ptr()),
                    &mut len,
                )
                .is_ok()
            };
            drop(proc_handle);

            if ok && len > 0 {
                let exe_path = String::from_utf16_lossy(&buf[..len as usize]);
                if let Some(stem) = Path::new(&exe_path).file_stem().and_then(|s| s.to_str()) {
                    let trimmed = stem.trim();
                    if !trimmed.is_empty()
                        && !trimmed.eq_ignore_ascii_case("ApplicationFrameHost")
                        && !trimmed.eq_ignore_ascii_case("TextInputHost")
                        && !trimmed.eq_ignore_ascii_case("ShellExperienceHost")
                        && !trimmed.eq_ignore_ascii_case("explorer")
                    {
                        collector.names.insert(trimmed.to_owned());
                    }
                }
            }
            BOOL(1)
        }

        let mut collector = Collector {
            self_pid: std::process::id(),
            names: BTreeSet::new(),
        };
        // SAFETY: `enum_cb` runs synchronously within `EnumWindows` while `collector` stays pinned on stack.
        let _ = unsafe {
            EnumWindows(
                Some(enum_cb),
                LPARAM(&mut collector as *mut Collector as isize),
            )
        };
        collector.names.into_iter().collect()
    }

    fn validate_and_normalize_caret_rect(
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    ) -> Option<ScreenRect> {
        const MAX_CARET_WIDTH_PHYS: i32 = 200;
        const MAX_CARET_HEIGHT_PHYS: i32 = 400;

        if left == 0 && top == 0 && right == 0 && bottom == 0 {
            return None;
        }
        let width = right.saturating_sub(left);
        let height = bottom.saturating_sub(top);
        if width < 0
            || height <= 0
            || width > MAX_CARET_WIDTH_PHYS
            || height > MAX_CARET_HEIGHT_PHYS
        {
            return None;
        }
        Some((left, top, right.max(left.saturating_add(1)), bottom))
    }

    pub(super) fn foreground_caret_screen_rect() -> Option<ScreenRect> {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `GetGUIThreadInfo(0, &mut info)` queries the foreground GUI thread atomically
        // into a stack-allocated `GUITHREADINFO` whose `cbSize` matches the struct byte size.
        let ok = unsafe { GetGUIThreadInfo(0, &mut info).is_ok() };
        if !ok || info.hwndCaret.0.is_null() {
            return None;
        }
        // SAFETY: `IsWindow` is a read-only Win32 liveness check on `hwndCaret`.
        if !unsafe { IsWindow(Some(info.hwndCaret)).as_bool() } {
            return None;
        }
        let rc = info.rcCaret;
        let (l, t, r, b) = validate_and_normalize_caret_rect(rc.left, rc.top, rc.right, rc.bottom)?;

        let mut top_left = POINT { x: l, y: t };
        let mut bottom_right = POINT { x: r, y: b };
        // SAFETY: `info.hwndCaret` was validated by `IsWindow`; `ClientToScreen` converts the
        // caret's client coordinates into physical screen pixels.
        let converted = unsafe {
            ClientToScreen(info.hwndCaret, &mut top_left).as_bool()
                && ClientToScreen(info.hwndCaret, &mut bottom_right).as_bool()
        };
        if !converted {
            return None;
        }
        if top_left.x <= -30_000 || top_left.y <= -30_000 || bottom_right.y <= top_left.y {
            return None;
        }
        Some((
            top_left.x,
            top_left.y,
            bottom_right.x.max(top_left.x.saturating_add(1)),
            bottom_right.y,
        ))
    }

    #[cfg(test)]
    mod tests {
        use cbx_platform_shared::WindowFocusBackend;

        use super::*;
        use crate::focus::WinWindowFocusBackend;

        #[test]
        fn caret_rect_validator_filters_synthetic_zero_and_oversized_rects() {
            assert_eq!(validate_and_normalize_caret_rect(0, 0, 0, 0), None);
            assert_eq!(validate_and_normalize_caret_rect(50, 20, 40, 40), None);
            assert_eq!(validate_and_normalize_caret_rect(10, 20, 12, 20), None);
            assert_eq!(validate_and_normalize_caret_rect(0, 0, 800, 600), None);
            assert_eq!(validate_and_normalize_caret_rect(0, 0, 250, 20), None);

            assert_eq!(
                validate_and_normalize_caret_rect(120, 44, 120, 62),
                Some((120, 44, 121, 62))
            );
            assert_eq!(
                validate_and_normalize_caret_rect(120, 44, 122, 62),
                Some((120, 44, 122, 62))
            );
        }

        #[test]
        fn is_foreground_window_rejects_null_and_invalid_tokens() {
            let backend = WinWindowFocusBackend::new();
            assert!(!backend.is_foreground_window(ForegroundWindowToken(0)));
            assert!(!backend.is_foreground_window(ForegroundWindowToken(-1)));
            assert!(
                backend
                    .restore_foreground_window(ForegroundWindowToken(0))
                    .is_err()
            );
            assert!(
                backend
                    .restore_foreground_window(ForegroundWindowToken(-1))
                    .is_err()
            );
            assert!(!backend.is_foreground_target_elevated(ForegroundWindowToken(0)));
            assert!(!backend.is_foreground_target_elevated(ForegroundWindowToken(-1)));
        }

        #[test]
        fn uac_elevation_decision_matrix_blocks_only_higher_privilege_targets() {
            assert!(should_block_for_uac_elevation(
                Some(false),
                TargetElevationProbe::Elevated
            ));
            assert!(should_block_for_uac_elevation(
                Some(false),
                TargetElevationProbe::AccessDenied
            ));
            assert!(!should_block_for_uac_elevation(
                Some(false),
                TargetElevationProbe::NotElevated
            ));
            assert!(!should_block_for_uac_elevation(
                Some(false),
                TargetElevationProbe::Unavailable
            ));
            assert!(!should_block_for_uac_elevation(
                Some(true),
                TargetElevationProbe::Elevated
            ));
            assert!(!should_block_for_uac_elevation(
                Some(true),
                TargetElevationProbe::AccessDenied
            ));
            assert!(!should_block_for_uac_elevation(
                None,
                TargetElevationProbe::Elevated
            ));
        }

        #[test]
        fn self_process_token_elevation_probe_succeeds_without_false_access_denied() {
            let self_elevated = current_process_is_elevated();
            assert!(self_elevated.is_some());
            let expected_probe = if self_elevated == Some(true) {
                TargetElevationProbe::Elevated
            } else {
                TargetElevationProbe::NotElevated
            };
            assert_eq!(probe_process_elevation(std::process::id()), expected_probe);
            assert_eq!(
                probe_process_elevation(0),
                TargetElevationProbe::Unavailable
            );
        }

        #[test]
        fn fullscreen_notification_state_matches_busy_d3d_and_presentation_only() {
            use windows::Win32::UI::Shell::{
                QUNS_ACCEPTS_NOTIFICATIONS, QUNS_APP, QUNS_NOT_PRESENT, QUNS_QUIET_TIME,
            };

            assert!(is_fullscreen_notification_state(QUNS_BUSY));
            assert!(is_fullscreen_notification_state(
                QUNS_RUNNING_D3D_FULL_SCREEN
            ));
            assert!(is_fullscreen_notification_state(QUNS_PRESENTATION_MODE));

            assert!(!is_fullscreen_notification_state(
                QUNS_ACCEPTS_NOTIFICATIONS
            ));
            assert!(!is_fullscreen_notification_state(QUNS_NOT_PRESENT));
            assert!(!is_fullscreen_notification_state(QUNS_APP));
            assert!(!is_fullscreen_notification_state(QUNS_QUIET_TIME));
        }
    }
}

#[cfg(target_os = "windows")]
mod popups {
    use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

    use cbx_model::{
        HoverPopupPlacement, RoundedBox, WindowRole, compute_transient_popup_origin,
        global_subclass_chain_table, global_window_chrome, global_window_roles,
    };
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GWL_EXSTYLE, GetCursorPos, GetForegroundWindow,
        GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HTTRANSPARENT, HWND_TOPMOST,
        IsWindow, IsWindowVisible, SW_HIDE, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SetForegroundWindow,
        SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_ERASEBKGND, WM_NCHITTEST, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
    };
    use windows::core::BOOL;

    use super::foreground::is_own_process_foreground;
    use crate::ffi::win32_hwnd::{
        ThreadInputAttachGuard, compute_visual_rect_for_main_hwnd, corner_radius_for_hwnd,
        forward_to_original_wndproc, install_wndproc_subclass, is_hwnd_live, is_layered_window,
        is_substantial_visible_hwnd, monitor_work_area_at_point, monitor_work_area_for_window,
        non_client_size_delta, resolve_registered_main_hwnd, shadow_margin_for_hwnd,
        suppress_dwm_frame_and_shadow,
    };

    static CONFIGURED_PREVIEW_HWND: AtomicUsize = AtomicUsize::new(0);
    static PREVIEW_CARD_REL_L: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_REL_T: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_REL_R: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_REL_B: AtomicI32 = AtomicI32::new(0);
    static PREVIEW_CARD_RADIUS_PHYS: AtomicI32 = AtomicI32::new(10);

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

    pub(super) fn register_tray_popup_window() {
        let _ = resolve_or_register_role_popup_hwnd(WindowRole::TrayMenu);
    }

    pub(super) fn reset_tray_popup_window() {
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

    pub(super) fn configure_transient_popup_window(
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

    pub(super) fn register_hover_preview_window() {
        let _ = resolve_or_register_role_popup_hwnd(WindowRole::HoverPreview);
    }

    pub(super) fn reset_hover_preview_window() {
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

    pub(super) fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
        let Some(preview_hwnd) = resolve_or_register_role_popup_hwnd(WindowRole::HoverPreview)
        else {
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

    pub(super) fn activate_hover_preview_popup() {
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

    pub(super) fn restore_main_window_focus_from_hover_preview() {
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

    pub(super) fn hide_hover_preview_popup() {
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

    pub(super) fn is_cursor_over_main_window() -> Option<bool> {
        let hwnd = resolve_registered_main_hwnd()?;
        let margin = shadow_margin_for_hwnd(hwnd);
        let radius = corner_radius_for_hwnd(hwnd);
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

    pub(super) fn is_cursor_over_hover_preview() -> Option<bool> {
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

    pub(super) fn is_cursor_over_tray_menu() -> Option<bool> {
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
}

#[cfg(target_os = "windows")]
impl WindowFocusBackend for WinWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        foreground::query_active_window_info()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        foreground::capture_foreground_window()
    }

    fn restore_foreground_window(&self, token: ForegroundWindowToken) -> Result<(), PlatformError> {
        foreground::restore_foreground_window(token)
    }

    fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_foreground_window(token)
    }

    fn is_foreground_target_elevated(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_foreground_target_elevated(token)
    }

    fn is_own_process_foreground(&self) -> bool {
        foreground::is_own_process_foreground()
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        foreground::list_running_desktop_apps()
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        foreground::foreground_caret_screen_rect()
    }

    fn is_fullscreen_app_active(&self) -> bool {
        foreground::is_fullscreen_app_active()
    }

    fn register_hover_preview_window(&self) {
        popups::register_hover_preview_window();
    }

    fn reset_hover_preview_window(&self) {
        popups::reset_hover_preview_window();
    }

    fn register_tray_popup_window(&self) {
        popups::register_tray_popup_window();
    }

    fn reset_tray_popup_window(&self) {
        popups::reset_tray_popup_window();
    }

    fn configure_transient_popup_window(
        &self,
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        popups::configure_transient_popup_window(
            phys_anchor_x,
            phys_anchor_y,
            phys_visual_w,
            phys_visual_h,
            phys_shadow_margin,
        );
    }

    fn position_hover_preview_popup(&self, placement: HoverPopupPlacement) -> bool {
        popups::position_hover_preview_popup(placement)
    }

    fn hide_hover_preview_popup(&self) {
        popups::hide_hover_preview_popup();
    }

    fn activate_hover_preview_popup(&self) {
        popups::activate_hover_preview_popup();
    }

    fn restore_main_window_focus_from_hover_preview(&self) {
        popups::restore_main_window_focus_from_hover_preview();
    }

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        popups::is_cursor_over_main_window()
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        popups::is_cursor_over_hover_preview()
    }

    fn is_cursor_over_tray_menu(&self) -> Option<bool> {
        popups::is_cursor_over_tray_menu()
    }
}

#[cfg(not(target_os = "windows"))]
impl WindowFocusBackend for WinWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }

    fn restore_foreground_window(
        &self,
        _token: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows focus backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn is_foreground_window(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_foreground_target_elevated(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_own_process_foreground(&self) -> bool {
        false
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        Vec::new()
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn is_fullscreen_app_active(&self) -> bool {
        false
    }

    fn register_hover_preview_window(&self) {}

    fn reset_hover_preview_window(&self) {}

    fn register_tray_popup_window(&self) {}

    fn reset_tray_popup_window(&self) {}

    fn configure_transient_popup_window(
        &self,
        _phys_anchor_x: i32,
        _phys_anchor_y: i32,
        _phys_visual_w: i32,
        _phys_visual_h: i32,
        _phys_shadow_margin: i32,
    ) {
    }

    fn position_hover_preview_popup(&self, _placement: HoverPopupPlacement) -> bool {
        false
    }

    fn hide_hover_preview_popup(&self) {}

    fn activate_hover_preview_popup(&self) {}

    fn restore_main_window_focus_from_hover_preview(&self) {}

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        None
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        None
    }

    fn is_cursor_over_tray_menu(&self) -> Option<bool> {
        None
    }
}
