//! Foreground-window change events through `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)`, delivered
//! out of context on a dedicated event thread that runs only while a sink is set.

use std::sync::Mutex;
use std::time::Instant;

use cbx_domain::{ForegroundWindowToken, PlatformError};
use cbx_platform_shared::{ForegroundChange, ForegroundChangeSink};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    EVENT_SYSTEM_FOREGROUND, GetWindowThreadProcessId, WINEVENT_OUTOFCONTEXT,
};

use crate::ffi::event_thread::{EventThread, occurred_at};

static SINK: Mutex<Option<ForegroundChangeSink>> = Mutex::new(None);
static WATCHER: Mutex<Option<EventThread>> = Mutex::new(None);

/// Installs, replaces or removes the foreground-change sink.
pub(super) fn watch(sink: Option<ForegroundChangeSink>) -> bool {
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
        match EventThread::start("clipboardx-foreground-watch", install, uninstall) {
            Ok(thread) => *watcher = Some(thread),
            Err(err) => {
                tracing::warn!(error = %err, "foreground change events are unavailable");
                return false;
            }
        }
    }
    true
}

fn install() -> Result<HWINEVENTHOOK, PlatformError> {
    // SAFETY: Out-of-context hook on this thread, which pumps messages until it uninstalls.
    let hook = unsafe {
        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            None,
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT,
        )
    };
    if hook.0.is_null() {
        return Err(PlatformError::window(
            "SetWinEventHook(EVENT_SYSTEM_FOREGROUND) failed".to_owned(),
        ));
    }
    Ok(hook)
}

fn uninstall(hook: HWINEVENTHOOK) {
    // SAFETY: `hook` was returned by `SetWinEventHook` on this thread and is removed once.
    unsafe {
        let _ = UnhookWinEvent(hook);
    }
}

unsafe extern "system" fn on_foreground(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    event_time_ms: u32,
) {
    let Some(sink) = SINK.lock().ok().and_then(|slot| slot.clone()) else {
        return;
    };
    let now = Instant::now();
    let (window, own_process) = if hwnd.0.is_null() {
        (None, false)
    } else {
        let mut pid = 0u32;
        // SAFETY: Read-only process query on the window the event names.
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        (
            Some(ForegroundWindowToken(hwnd.0 as isize)),
            pid == std::process::id(),
        )
    };
    sink(ForegroundChange {
        occurred_at: occurred_at(event_time_ms, now),
        window,
        own_process,
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn watcher_starts_with_a_sink_and_stops_without_one() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let sink: ForegroundChangeSink = Arc::new(move |_| {
            seen.fetch_add(1, Ordering::Relaxed);
        });
        assert!(watch(Some(sink)));
        assert!(WATCHER.lock().is_ok_and(|w| w.is_some()));
        assert!(watch(None));
        assert!(WATCHER.lock().is_ok_and(|w| w.is_none()));
    }
}
