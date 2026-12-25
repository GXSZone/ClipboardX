//! Event-driven Win32 fullscreen detection via `SHAppBarMessage(ABM_NEW)` / `ABN_FULLSCREENAPP`.
//!
//! Receives immediate notifications even when the foreground application toggles fullscreen
//! without changing foreground windows (such as browser F11 or borderless video playback).
//! The hidden AppBar window and its message thread exist only while a sink is installed.

use std::mem::size_of;
use std::sync::Mutex;
use std::time::Instant;

use cbx_domain::PlatformError;
use cbx_platform_shared::{FullscreenChange, FullscreenChangeSink};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    ABM_NEW, ABM_REMOVE, ABN_FULLSCREENAPP, APPBARDATA, SHAppBarMessage,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW,
    WS_POPUP,
};
use windows::core::PCWSTR;

use crate::ffi::event_thread::EventThread;

const WM_APP_FULLSCREEN_NOTIFY: u32 = 0x80F1;

const FULLSCREEN_CLASS_UTF16: &[u16] = &[
    b'C' as u16,
    b'l' as u16,
    b'i' as u16,
    b'p' as u16,
    b'b' as u16,
    b'o' as u16,
    b'a' as u16,
    b'r' as u16,
    b'd' as u16,
    b'X' as u16,
    b'F' as u16,
    b's' as u16,
    b'B' as u16,
    b'a' as u16,
    b'r' as u16,
    0,
];

static SINK: Mutex<Option<FullscreenChangeSink>> = Mutex::new(None);
static WATCHER: Mutex<Option<EventThread>> = Mutex::new(None);

/// Installs, replaces or removes the fullscreen-change sink; the AppBar lives exactly as long.
pub(super) fn watch(sink: Option<FullscreenChangeSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = SINK.lock() {
        *slot = sink;
    }
    let Ok(mut watcher) = WATCHER.lock() else {
        return false;
    };
    if !start {
        *watcher = None;
        return true;
    }
    if watcher.is_none() {
        match EventThread::start("clipboardx-fullscreen-watch", install, uninstall) {
            Ok(thread) => *watcher = Some(thread),
            Err(err) => {
                tracing::warn!(error = %err, "fullscreen AppBar events are unavailable");
                return false;
            }
        }
    }
    true
}

unsafe extern "system" fn fullscreen_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_APP_FULLSCREEN_NOTIFY && wparam.0 == ABN_FULLSCREENAPP as usize {
        let fullscreen = lparam.0 != 0;
        if let Some(sink) = SINK.lock().ok().and_then(|slot| slot.clone()) {
            sink(FullscreenChange {
                occurred_at: Instant::now(),
                fullscreen,
            });
        }
        return LRESULT(0);
    }
    // SAFETY: Standard default message processing for unhandled messages.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn install() -> Result<isize, PlatformError> {
    // SAFETY: Registers a lightweight private window class and creates a hidden 0x0 top-level
    // popup window (AppBar notifications require a top-level HWND, not `HWND_MESSAGE`) on the
    // dedicated event thread, then registers it with `SHAppBarMessage(ABM_NEW)`.
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None)
            .map(HINSTANCE::from)
            .unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(fullscreen_wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(FULLSCREEN_CLASS_UTF16.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(FULLSCREEN_CLASS_UTF16.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        )
        .map_err(|err| {
            PlatformError::window(format!("CreateWindowExW(fullscreen) failed: {err}"))
        })?;

        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            uCallbackMessage: WM_APP_FULLSCREEN_NOTIFY,
            ..Default::default()
        };
        if SHAppBarMessage(ABM_NEW, &mut abd) == 0 {
            let _ = DestroyWindow(hwnd);
            return Err(PlatformError::window(
                "SHAppBarMessage(ABM_NEW) returned 0".to_owned(),
            ));
        }
        Ok(hwnd.0 as isize)
    }
}

fn uninstall(raw_hwnd: isize) {
    let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
    // SAFETY: `hwnd` was created and registered on this thread in `install`.
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: size_of::<APPBARDATA>() as u32,
            hWnd: hwnd,
            ..Default::default()
        };
        let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
        let _ = DestroyWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn fullscreen_watcher_exists_only_while_a_sink_is_set() {
        let sink: FullscreenChangeSink = Arc::new(|_| {});
        assert!(watch(Some(sink)));
        assert!(WATCHER.lock().is_ok_and(|w| w.is_some()));
        assert!(watch(None));
        assert!(WATCHER.lock().is_ok_and(|w| w.is_none()));
    }
}
