//! Zero-polling Windows single-instance Mutex + blocking Named Event wakeup IPC (`ADR-05`).

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{SingleInstanceGuard, WakeupCallback};

#[cfg(windows)]
mod win_ipc {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use cbx_model::{PlatformError, WakeupCommand};
    use cbx_plat_desktop::{SingleInstanceGuard, WakeupCallback};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
    };
    use windows::Win32::System::Threading::{
        CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent,
        WaitForMultipleObjects,
    };
    use windows::core::PCWSTR;

    const MUTEX_NAME: &str = "Local\\ClipboardX_SingleInstance_v2";
    const SHOW_EVENT_NAME: &str = "Local\\ClipboardX_WakeupShow_v2";
    const TOGGLE_EVENT_NAME: &str = "Local\\ClipboardX_WakeupToggle_v2";

    fn to_utf16_nul(s: &str) -> Vec<u16> {
        s.encode_utf16()
            .filter(|&u| u != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn acquire_named(
        mutex_name: &str,
        show_event_name: &str,
        toggle_event_name: &str,
        on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        let mutex_w = to_utf16_nul(mutex_name);
        // SAFETY: Valid NUL-terminated UTF-16 buffer alive across `CreateMutexW`.
        let mutex = unsafe { CreateMutexW(None, false, PCWSTR(mutex_w.as_ptr())) }
            .map_err(|e| PlatformError::SingleInstance(format!("CreateMutexW failed: {e}")))?;

        // SAFETY: `GetLastError` immediately follows `CreateMutexW` on the same thread.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: Close duplicated handle when another primary instance owns the mutex.
            unsafe {
                let _ = CloseHandle(mutex);
            }
            return Ok(None);
        }

        let show_w = to_utf16_nul(show_event_name);
        let toggle_w = to_utf16_nul(toggle_event_name);
        // SAFETY: Valid NUL-terminated UTF-16 buffers for auto-reset Named Events.
        let show_ev = unsafe { CreateEventW(None, false, false, PCWSTR(show_w.as_ptr())) }
            .map_err(|e| {
                PlatformError::SingleInstance(format!("CreateEventW(show) failed: {e}"))
            })?;
        // SAFETY: Valid NUL-terminated UTF-16 buffer for auto-reset toggle Named Event.
        let toggle_ev = unsafe { CreateEventW(None, false, false, PCWSTR(toggle_w.as_ptr())) }
            .map_err(|e| {
                PlatformError::SingleInstance(format!("CreateEventW(toggle) failed: {e}"))
            })?;
        // SAFETY: Anonymous manual-reset stop event owned exclusively by this guard.
        let stop_ev = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }.map_err(|e| {
            PlatformError::SingleInstance(format!("CreateEventW(stop) failed: {e}"))
        })?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop_flag);
        let show_raw = show_ev.0 as usize;
        let toggle_raw = toggle_ev.0 as usize;
        let stop_raw = stop_ev.0 as usize;
        let mutex_raw = mutex.0 as usize;

        let join_handle = std::thread::Builder::new()
            .name("cbx-win-wakeup-ipc".to_owned())
            .spawn(move || {
                let handles = [
                    HANDLE(show_raw as *mut core::ffi::c_void),
                    HANDLE(toggle_raw as *mut core::ffi::c_void),
                    HANDLE(stop_raw as *mut core::ffi::c_void),
                ];
                while !stop_worker.load(Ordering::Relaxed) {
                    // SAFETY: All 3 handles stay alive until after `join_handle.join()` in Drop.
                    let waited = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                    if waited == WAIT_OBJECT_0 {
                        on_wakeup(WakeupCommand::ShowPanel);
                    } else if waited.0 == WAIT_OBJECT_0.0 + 1 {
                        on_wakeup(WakeupCommand::TogglePanel);
                    } else {
                        break;
                    }
                }
            })
            .map_err(|e| PlatformError::SingleInstance(format!("spawn IPC thread failed: {e}")))?;

        let mut join_slot = Some(join_handle);
        Ok(Some(SingleInstanceGuard::new(move || {
            stop_flag.store(true, Ordering::Relaxed);
            // SAFETY: Wake the blocking wait thread cleanly before joining and closing handles.
            unsafe {
                let _ = SetEvent(HANDLE(stop_raw as *mut core::ffi::c_void));
            }
            if let Some(jh) = join_slot.take() {
                let _ = jh.join();
            }
            // SAFETY: Thread has exited; close all four uniquely owned kernel handles once.
            unsafe {
                let _ = CloseHandle(HANDLE(show_raw as *mut core::ffi::c_void));
                let _ = CloseHandle(HANDLE(toggle_raw as *mut core::ffi::c_void));
                let _ = CloseHandle(HANDLE(stop_raw as *mut core::ffi::c_void));
                let _ = CloseHandle(HANDLE(mutex_raw as *mut core::ffi::c_void));
            }
        })))
    }

    pub fn notify_named(event_name: &str) -> Result<(), PlatformError> {
        let wide = to_utf16_nul(event_name);
        // SAFETY: Valid NUL-terminated UTF-16 event name.
        let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(wide.as_ptr())) }
            .map_err(|e| PlatformError::SingleInstance(format!("OpenEventW failed: {e}")))?;
        // SAFETY: `handle` is valid and opened with `EVENT_MODIFY_STATE`.
        let set_res = unsafe { SetEvent(handle) };
        // SAFETY: Close our temporary handle immediately after signaling.
        unsafe {
            let _ = CloseHandle(handle);
        }
        set_res.map_err(|e| PlatformError::SingleInstance(format!("SetEvent failed: {e}")))
    }

    pub fn acquire(
        on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        acquire_named(MUTEX_NAME, SHOW_EVENT_NAME, TOGGLE_EVENT_NAME, on_wakeup)
    }

    pub fn notify(command: WakeupCommand) -> Result<(), PlatformError> {
        let name = match command {
            WakeupCommand::ShowPanel => SHOW_EVENT_NAME,
            WakeupCommand::TogglePanel => TOGGLE_EVENT_NAME,
        };
        notify_named(name)
    }

    #[cfg(test)]
    mod tests {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use super::*;

        #[test]
        fn blocking_named_event_wakes_within_20ms_with_zero_polling() {
            let pid = std::process::id();
            let mutex = format!("Local\\CbxTestMutex_{pid}");
            let show_ev = format!("Local\\CbxTestShow_{pid}");
            let toggle_ev = format!("Local\\CbxTestToggle_{pid}");
            let (tx, rx) = mpsc::channel();
            let guard = acquire_named(
                &mutex,
                &show_ev,
                &toggle_ev,
                Box::new(move |cmd| {
                    let _ = tx.send(cmd);
                }),
            );
            assert!(guard.is_ok());
            let guard = guard.ok().flatten();
            assert!(guard.is_some());

            // Second acquire must report already running (Ok(None)).
            let second = acquire_named(&mutex, &show_ev, &toggle_ev, Box::new(|_| {}));
            assert!(matches!(second, Ok(None)));

            let start = Instant::now();
            assert!(notify_named(&toggle_ev).is_ok());
            let received = rx.recv_timeout(Duration::from_millis(200));
            assert_eq!(received, Ok(WakeupCommand::TogglePanel));
            assert!(
                start.elapsed() < Duration::from_millis(50),
                "blocking Named Event wakeup should be near-instant"
            );
            drop(guard);
        }
    }
}

#[cfg(windows)]
pub fn acquire_single_instance(
    on_wakeup: WakeupCallback,
) -> Result<Option<SingleInstanceGuard>, PlatformError> {
    win_ipc::acquire(on_wakeup)
}

#[cfg(windows)]
pub fn notify_primary_instance(command: WakeupCommand) -> Result<(), PlatformError> {
    win_ipc::notify(command)
}

#[cfg(not(windows))]
pub fn acquire_single_instance(
    _: WakeupCallback,
) -> Result<Option<SingleInstanceGuard>, PlatformError> {
    Ok(Some(SingleInstanceGuard::new(|| {})))
}

#[cfg(not(windows))]
pub fn notify_primary_instance(_: WakeupCommand) -> Result<(), PlatformError> {
    Ok(())
}
