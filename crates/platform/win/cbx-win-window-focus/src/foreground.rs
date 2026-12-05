//! Win32 external foreground window tracking, UAC elevation probe & caret lookup.

#[cfg(windows)]
mod imp {
    use std::collections::BTreeSet;
    use std::path::Path;

    use cbx_model::{ForegroundWindowToken, NativeWindowHandle, PhysicalRect, PlatformError};
    use cbx_plat_window_focus::ActiveWindowInfo;
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, HANDLE, HWND, LPARAM, POINT,
    };
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    use windows::Win32::System::Threading::{
        AttachThreadInput, GetCurrentProcess, GetCurrentThreadId, OpenProcess, OpenProcessToken,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic,
        IsWindowVisible, SW_RESTORE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos,
        ShowWindow,
    };
    use windows::core::{BOOL, PWSTR};

    fn read_title(hwnd: HWND) -> Option<String> {
        // SAFETY: `GetWindowTextLengthW` does not block across process boundaries.
        let raw_len = unsafe { GetWindowTextLengthW(hwnd) };
        if raw_len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; (raw_len as usize).min(512) + 1];
        // SAFETY: `buf` is sized for `copied` UTF-16 code units plus NUL terminator.
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if copied <= 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..copied as usize]);
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    fn process_exe_stem(pid: u32) -> Option<String> {
        if pid == 0 {
            return None;
        }
        // SAFETY: Requests read-only limited process information for `pid`.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()? };
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        // SAFETY: `handle` is open and `buf` holds `len` writable UTF-16 units.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR::from_raw(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
        };
        // SAFETY: Always close the opened process handle.
        unsafe {
            let _ = CloseHandle(handle);
        }
        if !ok || len == 0 {
            return None;
        }
        let exe = String::from_utf16_lossy(&buf[..len as usize]);
        Path::new(&exe)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned)
    }

    pub fn query_active_window_info() -> ActiveWindowInfo {
        // SAFETY: Read-only foreground HWND lookup.
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return ActiveWindowInfo::default();
        }
        let mut pid = 0u32;
        // SAFETY: `hwnd` is non-null; writes owning PID into stack `pid`.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        ActiveWindowInfo {
            app_name: process_exe_stem(pid),
            window_title: read_title(hwnd),
            process_id: (pid != 0).then_some(pid),
        }
    }

    pub fn capture_foreground() -> Option<ForegroundWindowToken> {
        // SAFETY: Read-only Win32 foreground query and PID filter preventing self-capture.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == std::process::id() {
                return None;
            }
            Some(ForegroundWindowToken(hwnd.0 as isize))
        }
    }

    pub fn restore_foreground(token: ForegroundWindowToken) -> Result<(), PlatformError> {
        let hwnd = HWND(token.0 as *mut core::ffi::c_void);
        if hwnd.0.is_null() {
            return Err(PlatformError::Window("null foreground HWND".to_owned()));
        }
        // SAFETY: Win32 gracefully returns FALSE if the external HWND closed meanwhile.
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            if SetForegroundWindow(hwnd).as_bool() {
                return Ok(());
            }
            // Fallback: transiently attach current input thread to foreground thread to bypass
            // Windows foreground lock when restoring the previous external target window.
            let fg = GetForegroundWindow();
            let fg_tid = if fg.0.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, None)
            };
            let cur_tid = GetCurrentThreadId();
            let attached = fg_tid != 0
                && fg_tid != cur_tid
                && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let restored = SetForegroundWindow(hwnd).as_bool();
            if attached {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
            if !restored {
                return Err(PlatformError::Window(
                    "SetForegroundWindow returned false".to_owned(),
                ));
            }
        }
        Ok(())
    }

    pub fn is_foreground(token: ForegroundWindowToken) -> bool {
        // SAFETY: Read-only foreground HWND comparison.
        let cur = unsafe { GetForegroundWindow() };
        cur.0 as isize == token.0 && token.0 != 0
    }

    pub fn is_own_process_foreground() -> bool {
        // SAFETY: Read-only foreground PID comparison against `std::process::id()`.
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return false;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            pid == std::process::id()
        }
    }

    fn current_process_elevated() -> bool {
        let mut token = HANDLE::default();
        // SAFETY: Read-only token elevation query on current process.
        unsafe {
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
                return false;
            }
            let mut elev = TOKEN_ELEVATION::default();
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(token);
            ok && elev.TokenIsElevated != 0
        }
    }

    pub fn is_target_elevated(token: ForegroundWindowToken) -> bool {
        if token.0 == 0 || current_process_elevated() {
            return false;
        }
        let hwnd = HWND(token.0 as *mut core::ffi::c_void);
        let mut pid = 0u32;
        // SAFETY: Queries target window PID and inspects its token elevation.
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == std::process::id() {
                return false;
            }
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(proc_h) => {
                    let mut ptok = HANDLE::default();
                    let res = match OpenProcessToken(proc_h, TOKEN_QUERY, &mut ptok) {
                        Ok(()) => {
                            let mut elev = TOKEN_ELEVATION::default();
                            let mut ret = 0u32;
                            let ok = GetTokenInformation(
                                ptok,
                                TokenElevation,
                                Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
                                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                                &mut ret,
                            )
                            .is_ok();
                            let _ = CloseHandle(ptok);
                            ok && elev.TokenIsElevated != 0
                        }
                        Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
                    };
                    let _ = CloseHandle(proc_h);
                    res
                }
                Err(e) => e.code() == ERROR_ACCESS_DENIED.to_hresult(),
            }
        }
    }

    pub fn list_running_apps() -> Vec<String> {
        unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
            // SAFETY: `lparam` points to the stack-pinned `BTreeSet` alive during `EnumWindows`.
            let set = unsafe { &mut *(lparam.0 as *mut BTreeSet<String>) };
            // SAFETY: Read-only window visibility and PID lookup.
            if unsafe { IsWindowVisible(hwnd).as_bool() } {
                let mut pid = 0u32;
                unsafe {
                    GetWindowThreadProcessId(hwnd, Some(&mut pid));
                }
                if pid != std::process::id()
                    && let Some(stem) = process_exe_stem(pid)
                {
                    set.insert(stem);
                }
            }
            BOOL(1)
        }
        let mut names = BTreeSet::new();
        // SAFETY: `cb` executes synchronously while `names` is pinned on stack.
        let _ = unsafe {
            EnumWindows(
                Some(cb),
                LPARAM(&mut names as *mut BTreeSet<String> as isize),
            )
        };
        names.into_iter().collect()
    }

    pub fn foreground_caret_rect() -> Option<PhysicalRect> {
        // SAFETY: Read-only Win32 GUI thread caret query + client-to-screen conversion.
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return None;
            }
            let tid = GetWindowThreadProcessId(fg, None);
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(tid, &mut info).is_err() || info.hwndCaret.0.is_null() {
                return None;
            }
            let mut tl = POINT {
                x: info.rcCaret.left,
                y: info.rcCaret.top,
            };
            let mut br = POINT {
                x: info.rcCaret.right,
                y: info.rcCaret.bottom,
            };
            if !ClientToScreen(info.hwndCaret, &mut tl).as_bool()
                || !ClientToScreen(info.hwndCaret, &mut br).as_bool()
            {
                return None;
            }
            Some(PhysicalRect::new(
                tl.x,
                tl.y,
                (br.x - tl.x).max(1),
                (br.y - tl.y).max(1),
            ))
        }
    }

    pub fn active_handle() -> Option<NativeWindowHandle> {
        // SAFETY: Read-only foreground HWND lookup.
        let h = unsafe { GetForegroundWindow() };
        NativeWindowHandle::new(h.0 as usize)
    }

    pub fn bring_to_front(raw: usize, keep_topmost: bool) {
        if raw == 0 {
            return;
        }
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let z = if keep_topmost {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        // SAFETY: Brings our owned main HWND to front without changing geometry.
        unsafe {
            let _ = SetWindowPos(hwnd, Some(z), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use cbx_model::{ForegroundWindowToken, NativeWindowHandle, PhysicalRect, PlatformError};
    use cbx_plat_window_focus::ActiveWindowInfo;

    pub fn query_active_window_info() -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }
    pub fn capture_foreground() -> Option<ForegroundWindowToken> {
        None
    }
    pub fn restore_foreground(_: ForegroundWindowToken) -> Result<(), PlatformError> {
        Ok(())
    }
    pub fn is_foreground(_: ForegroundWindowToken) -> bool {
        false
    }
    pub fn is_own_process_foreground() -> bool {
        false
    }
    pub fn is_target_elevated(_: ForegroundWindowToken) -> bool {
        false
    }
    pub fn list_running_apps() -> Vec<String> {
        Vec::new()
    }
    pub fn foreground_caret_rect() -> Option<PhysicalRect> {
        None
    }
    pub fn active_handle() -> Option<NativeWindowHandle> {
        None
    }
    pub fn bring_to_front(_: usize, _: bool) {}
}

pub use imp::*;
