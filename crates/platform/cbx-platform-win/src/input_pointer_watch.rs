//! Desktop-wide pointer button presses and releases through a `WH_MOUSE_LL` hook that exists only
//! while a sink is set; the hook callback reports and returns at once, never waiting on the UI.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use cbx_domain::PlatformError;
use cbx_platform_shared::{
    PointerButton, PointerButtonEvent, PointerButtonSink, PointerMotionSink,
};
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetWindowThreadProcessId, HC_ACTION, HHOOK, MSLLHOOKSTRUCT, SetWindowsHookExW,
    UnhookWindowsHookEx, WH_MOUSE_LL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP, WindowFromPoint,
};

use crate::ffi::event_thread::{EventThread, occurred_at};

static SINK: Mutex<Option<PointerButtonSink>> = Mutex::new(None);
static MOTION_ARMED: AtomicBool = AtomicBool::new(false);
static MOTION_SINK: Mutex<Option<PointerMotionSink>> = Mutex::new(None);
static WATCHER: Mutex<Option<EventThread>> = Mutex::new(None);

const XBUTTON1: u32 = 0x0001;
const XBUTTON2: u32 = 0x0002;

fn sync_watcher_thread() -> bool {
    let any_active =
        SINK.lock().ok().is_some_and(|s| s.is_some()) || MOTION_ARMED.load(Ordering::Acquire);
    let Ok(mut watcher) = WATCHER.lock() else {
        return false;
    };
    if !any_active {
        *watcher = None;
        return true;
    }
    if watcher.is_none() {
        match EventThread::start("clipboardx-pointer-watch", install, uninstall) {
            Ok(thread) => *watcher = Some(thread),
            Err(err) => {
                tracing::warn!(error = %err, "desktop pointer events are unavailable");
                return false;
            }
        }
    }
    true
}

/// Installs, replaces or removes the pointer-button sink; the hook lives only while any sink is set.
pub(super) fn watch(sink: Option<PointerButtonSink>) -> bool {
    if let Ok(mut slot) = SINK.lock() {
        *slot = sink;
    }
    sync_watcher_thread()
}

/// Installs, replaces or removes the on-demand pointer-motion sink.
pub(super) fn watch_motion(sink: Option<PointerMotionSink>) -> bool {
    let enabled = sink.is_some();
    if let Ok(mut slot) = MOTION_SINK.lock() {
        *slot = sink;
    }
    MOTION_ARMED.store(enabled, Ordering::Release);
    sync_watcher_thread()
}

fn install() -> Result<HHOOK, PlatformError> {
    // SAFETY: Low-level hook on this thread, which pumps messages until it uninstalls.
    unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) }.map_err(|err| {
        PlatformError::window(format!("SetWindowsHookExW(WH_MOUSE_LL) failed: {err}"))
    })
}

fn uninstall(hook: HHOOK) {
    // SAFETY: `hook` was installed on this thread and is removed once.
    unsafe {
        let _ = UnhookWindowsHookEx(hook);
    }
}

/// Button and press state for a low-level mouse message; `None` for moves and wheels.
pub(super) const fn classify_button_message(
    msg: u32,
    mouse_data: u32,
) -> Option<(PointerButton, bool)> {
    let xbutton = (mouse_data >> 16) & 0xFFFF;
    match msg {
        WM_LBUTTONDOWN => Some((PointerButton::Left, true)),
        WM_LBUTTONUP => Some((PointerButton::Left, false)),
        WM_RBUTTONDOWN => Some((PointerButton::Right, true)),
        WM_RBUTTONUP => Some((PointerButton::Right, false)),
        WM_MBUTTONDOWN => Some((PointerButton::Middle, true)),
        WM_MBUTTONUP => Some((PointerButton::Middle, false)),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let pressed = msg == WM_XBUTTONDOWN;
            match xbutton {
                XBUTTON1 => Some((PointerButton::Back, pressed)),
                XBUTTON2 => Some((PointerButton::Forward, pressed)),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_own_window_at(point: POINT) -> bool {
    // SAFETY: Read-only hit test and process query.
    unsafe {
        let hwnd = WindowFromPoint(point);
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == std::process::id()
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam.0 != 0 {
        // SAFETY: For `HC_ACTION` the system passes a valid `MSLLHOOKSTRUCT` for this call.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;
        if msg == WM_MOUSEMOVE {
            if MOTION_ARMED.load(Ordering::Acquire)
                && let Some(sink) = MOTION_SINK.try_lock().ok().and_then(|slot| slot.clone())
            {
                sink((info.pt.x, info.pt.y));
            }
        } else if let Some((button, pressed)) = classify_button_message(msg, info.mouseData)
            && let Some(sink) = SINK.lock().ok().and_then(|slot| slot.clone())
        {
            sink(PointerButtonEvent {
                occurred_at: occurred_at(info.time, Instant::now()),
                button,
                pressed,
                position: (info.pt.x, info.pt.y),
                over_own_window: is_own_window_at(info.pt),
            });
        }
    }
    // SAFETY: Required forwarding to the rest of the hook chain.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn button_messages_map_to_buttons_and_moves_are_ignored() {
        assert_eq!(
            classify_button_message(WM_LBUTTONDOWN, 0),
            Some((PointerButton::Left, true))
        );
        assert_eq!(
            classify_button_message(WM_RBUTTONUP, 0),
            Some((PointerButton::Right, false))
        );
        assert_eq!(
            classify_button_message(WM_MBUTTONDOWN, 0),
            Some((PointerButton::Middle, true))
        );
        assert_eq!(
            classify_button_message(WM_XBUTTONDOWN, XBUTTON1 << 16),
            Some((PointerButton::Back, true))
        );
        assert_eq!(
            classify_button_message(WM_XBUTTONUP, XBUTTON2 << 16),
            Some((PointerButton::Forward, false))
        );
        assert_eq!(classify_button_message(0x0200, 0), None);
        assert_eq!(classify_button_message(0x020A, 0), None);
    }

    #[test]
    fn watcher_hook_exists_only_while_a_sink_is_set() {
        let sink: PointerButtonSink = Arc::new(|_| {});
        assert!(watch(Some(sink)));
        assert!(WATCHER.lock().is_ok_and(|w| w.is_some()));
        assert!(watch(None));
        assert!(WATCHER.lock().is_ok_and(|w| w.is_none()));
    }
}
