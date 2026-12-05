//! Independent Windows `WM_POWERBROADCAST` listener decoupled from keyboard hooks.

use cbx_model::PlatformError;
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard};

#[cfg(windows)]
mod imp {
    use std::sync::{Mutex, OnceLock};

    use cbx_model::{PlatformError, PowerEvent};
    use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage, RegisterClassW, TranslateMessage,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_DESTROY, WM_POWERBROADCAST, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
    const PBT_APMRESUMESUSPEND: usize = 0x0007;

    static POWER_CB: OnceLock<Mutex<Option<PowerEventCallback>>> = OnceLock::new();

    fn cb_slot() -> &'static Mutex<Option<PowerEventCallback>> {
        POWER_CB.get_or_init(|| Mutex::new(None))
    }

    unsafe extern "system" fn power_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_POWERBROADCAST
            && (wparam.0 == PBT_APMRESUMEAUTOMATIC || wparam.0 == PBT_APMRESUMESUSPEND)
            && let Ok(guard) = cb_slot().lock()
            && let Some(cb) = guard.as_ref()
        {
            cb(PowerEvent::SystemResumed);
        }
        if msg == WM_CLOSE {
            // SAFETY: Destroys our hidden message-only window when signaled to stop.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return LRESULT(0);
        }
        if msg == WM_DESTROY {
            // SAFETY: Posts `WM_QUIT` on the owning power-listener thread so `GetMessageW` exits cleanly.
            unsafe {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        // SAFETY: Standard Win32 default window procedure forwarding.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    pub fn subscribe(
        callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        if let Ok(mut guard) = cb_slot().lock() {
            *guard = Some(callback);
        }
        let (tx, rx) = std::sync::mpsc::channel::<usize>();
        let join = std::thread::Builder::new()
            .name("cbx-win-power".to_owned())
            .spawn(move || {
                let class_w: Vec<u16> = "ClipboardXPowerHidden_v2\0".encode_utf16().collect();
                // SAFETY: Hidden message-only window dedicated to `WM_POWERBROADCAST`.
                unsafe {
                    let hinst = GetModuleHandleW(None).unwrap_or_default();
                    let wc = WNDCLASSW {
                        lpfnWndProc: Some(power_wnd_proc),
                        hInstance: hinst.into(),
                        lpszClassName: PCWSTR(class_w.as_ptr()),
                        ..Default::default()
                    };
                    let _ = RegisterClassW(&wc);
                    let Ok(hwnd) = CreateWindowExW(
                        WINDOW_EX_STYLE(0),
                        PCWSTR(class_w.as_ptr()),
                        PCWSTR::null(),
                        WINDOW_STYLE(0),
                        0,
                        0,
                        0,
                        0,
                        Some(HWND_MESSAGE),
                        None,
                        Some(hinst.into()),
                        None,
                    ) else {
                        let _ = tx.send(0);
                        return;
                    };
                    let _ = tx.send(hwnd.0 as usize);
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            })
            .map_err(|e| PlatformError::Window(format!("spawn power thread failed: {e}")))?;

        let hwnd_raw = rx.recv().unwrap_or(0);
        let mut join_slot = Some(join);
        Ok(PowerSubscriptionGuard::new(move || {
            if let Ok(mut guard) = cb_slot().lock() {
                *guard = None;
            }
            if hwnd_raw != 0 {
                // SAFETY: Signals the hidden message window to exit its message loop.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(hwnd_raw as *mut core::ffi::c_void)),
                        WM_CLOSE,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            if let Some(jh) = join_slot.take() {
                let _ = jh.join();
            }
        }))
    }
}

#[cfg(windows)]
pub fn subscribe(callback: PowerEventCallback) -> Result<PowerSubscriptionGuard, PlatformError> {
    imp::subscribe(callback)
}

#[cfg(not(windows))]
pub fn subscribe(_: PowerEventCallback) -> Result<PowerSubscriptionGuard, PlatformError> {
    Ok(PowerSubscriptionGuard::noop())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn power_subscription_drops_cleanly_without_hanging() {
        let guard = subscribe(Box::new(|_| {}));
        assert!(guard.is_ok());
        let start = Instant::now();
        drop(guard);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "dropping power subscription took too long: {:?}",
            start.elapsed()
        );
    }
}
