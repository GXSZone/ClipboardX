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
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, POINT, RECT};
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
        BringWindowToTop, EnumWindows, GUITHREADINFO, GW_OWNER, GWL_EXSTYLE, GWL_STYLE,
        GetForegroundWindow, GetGUIThreadInfo, GetWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_RESTORE, SetForegroundWindow, ShowWindow, WS_CAPTION, WS_CHILD,
        WS_EX_TOOLWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_THICKFRAME,
    };
    use windows::core::{BOOL, PWSTR};

    use crate::ffi::win32_hwnd::{
        OwnedHandle, ThreadInputAttachGuard, is_layered_window, is_substantial_visible_hwnd,
        monitor_full_rect_for_window, register_main_hwnd,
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

    /// Pure Win32 style/geometry classifier identifying transient focus-sensitive popups
    /// (such as Chromium/Firefox browser extension popups and tray flyouts) that immediately
    /// self-dismiss when another process steals OS foreground activation.
    pub(super) fn classify_transient_popup_style(
        style: u32,
        ex_style: u32,
        has_owner: bool,
        win_rect: ScreenRect,
        mon_rect: Option<ScreenRect>,
    ) -> bool {
        let is_popup = (style & WS_POPUP.0) != 0 && (style & WS_CHILD.0) == 0;
        if !is_popup {
            return false;
        }
        let main_frame_bits = WS_CAPTION.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0 | WS_MAXIMIZEBOX.0;
        if (style & main_frame_bits) != 0 {
            return false;
        }
        let is_toolwindow = (ex_style & WS_EX_TOOLWINDOW.0) != 0;
        if !has_owner && !is_toolwindow {
            return false;
        }
        let win_w = i64::from(win_rect.2) - i64::from(win_rect.0);
        let win_h = i64::from(win_rect.3) - i64::from(win_rect.1);
        if win_w < 40 || win_h < 40 {
            return false;
        }
        if let Some((ml, mt, mr, mb)) = mon_rect {
            let mon_w = (i64::from(mr) - i64::from(ml)).max(1);
            let mon_h = (i64::from(mb) - i64::from(mt)).max(1);
            // Exclude borderless fullscreen games or full-monitor overlays (`>= 75%` monitor area).
            if win_w * win_h * 4 >= mon_w * mon_h * 3 {
                return false;
            }
        }
        true
    }

    pub(super) fn is_transient_popup_target(token: ForegroundWindowToken) -> bool {
        if token.0 == 0 {
            return false;
        }
        let hwnd = HWND(token.0 as *mut core::ffi::c_void);
        // SAFETY: Validates `hwnd` liveness and process ownership before reading Win32 window
        // styles, owner relationship, and screen bounds.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                return false;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == std::process::id() {
                return false;
            }
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
            let has_owner = GetWindow(hwnd, GW_OWNER)
                .ok()
                .is_some_and(|owner| !owner.0.is_null());
            let mut wr = RECT::default();
            if GetWindowRect(hwnd, &mut wr).is_err() {
                return false;
            }
            let mon = monitor_full_rect_for_window(hwnd);
            classify_transient_popup_style(
                style,
                ex_style,
                has_owner,
                (wr.left, wr.top, wr.right, wr.bottom),
                mon,
            )
        }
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
        fn counterexample_browser_extension_popup_classified_as_transient_while_main_apps_are_not()
        {
            let mon = Some((0, 0, 1920, 1080));
            // Chromium / Firefox browser extension popup: `WS_POPUP` bubble owned by the browser
            // top-level window without `WS_THICKFRAME` / `WS_MINIMIZEBOX` / `WS_CAPTION`.
            assert!(classify_transient_popup_style(
                WS_POPUP.0,
                0,
                true,
                (1420, 72, 1780, 612),
                mon,
            ));
            // Unowned floating tray / IME flyout with `WS_EX_TOOLWINDOW`.
            assert!(classify_transient_popup_style(
                WS_POPUP.0,
                WS_EX_TOOLWINDOW.0,
                false,
                (1520, 680, 1880, 1020),
                mon,
            ));
            // Browser / Electron / VS Code main window (`WS_THICKFRAME | WS_MINIMIZEBOX`).
            assert!(!classify_transient_popup_style(
                WS_POPUP.0 | WS_THICKFRAME.0 | WS_MINIMIZEBOX.0,
                0,
                false,
                (100, 80, 1600, 980),
                mon,
            ));
            // Custom borderless standalone desktop app on taskbar (`WS_POPUP`, no owner, no toolwindow).
            assert!(!classify_transient_popup_style(
                WS_POPUP.0,
                0,
                false,
                (300, 200, 1100, 820),
                mon,
            ));
        }

        #[test]
        fn property_transient_popup_classifier_rejects_resizable_or_fullscreen_windows() {
            let mon = Some((-1920, 0, 0, 1080));
            for frame_bit in [
                WS_CAPTION.0,
                WS_THICKFRAME.0,
                WS_MINIMIZEBOX.0,
                WS_MAXIMIZEBOX.0,
                WS_CHILD.0,
            ] {
                for has_owner in [false, true] {
                    for tool in [0_u32, WS_EX_TOOLWINDOW.0] {
                        assert!(!classify_transient_popup_style(
                            WS_POPUP.0 | frame_bit,
                            tool,
                            has_owner,
                            (-600, 80, -220, 560),
                            mon,
                        ));
                    }
                }
            }
            // Borderless fullscreen game or full-monitor overlay must never be treated as a small popup.
            assert!(!classify_transient_popup_style(
                WS_POPUP.0,
                WS_EX_TOOLWINDOW.0,
                true,
                (-1920, 0, 0, 1080),
                mon,
            ));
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

    fn is_transient_popup_target(&self, token: ForegroundWindowToken) -> bool {
        foreground::is_transient_popup_target(token)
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
        crate::ffi::popup_hwnd::register_hover_preview_window();
    }

    fn reset_hover_preview_window(&self) {
        crate::ffi::popup_hwnd::reset_hover_preview_window();
    }

    fn register_tray_popup_window(&self) {
        crate::ffi::popup_hwnd::register_tray_popup_window();
    }

    fn reset_tray_popup_window(&self) {
        crate::ffi::popup_hwnd::reset_tray_popup_window();
    }

    fn configure_transient_popup_window(
        &self,
        phys_anchor_x: i32,
        phys_anchor_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        crate::ffi::popup_hwnd::configure_transient_popup_window(
            phys_anchor_x,
            phys_anchor_y,
            phys_visual_w,
            phys_visual_h,
            phys_shadow_margin,
        );
    }

    fn place_transient_popup_exact(
        &self,
        phys_vis_x: i32,
        phys_vis_y: i32,
        phys_visual_w: i32,
        phys_visual_h: i32,
        phys_shadow_margin: i32,
        activate: bool,
        exclude_from_capture: bool,
    ) -> bool {
        crate::ffi::popup_hwnd::place_transient_popup_exact(
            phys_vis_x,
            phys_vis_y,
            phys_visual_w,
            phys_visual_h,
            phys_shadow_margin,
            activate,
            exclude_from_capture,
        )
    }

    fn position_hover_preview_popup(&self, placement: HoverPopupPlacement) -> bool {
        crate::ffi::popup_hwnd::position_hover_preview_popup(placement)
    }

    fn hide_hover_preview_popup(&self) {
        crate::ffi::popup_hwnd::hide_hover_preview_popup();
    }

    fn activate_hover_preview_popup(&self) {
        crate::ffi::popup_hwnd::activate_hover_preview_popup(
            foreground::is_own_process_foreground(),
        );
    }

    fn restore_main_window_focus_from_hover_preview(&self) {
        crate::ffi::popup_hwnd::restore_main_window_focus_from_hover_preview();
    }

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        crate::ffi::popup_hwnd::is_cursor_over_main_window()
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        crate::ffi::popup_hwnd::is_cursor_over_hover_preview()
    }

    fn is_cursor_over_tray_menu(&self) -> Option<bool> {
        crate::ffi::popup_hwnd::is_cursor_over_tray_menu()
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
