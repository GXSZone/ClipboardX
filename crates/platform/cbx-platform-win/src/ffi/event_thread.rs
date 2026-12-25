//! Dedicated message-loop threads for out-of-context Win32 event sources (`SetWinEventHook`,
//! `WH_MOUSE_LL`): both deliver their callbacks on the installing thread only while it pumps
//! messages, so each source owns one thread that installs on start and uninstalls on `WM_QUIT`.

use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cbx_domain::PlatformError;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, WM_QUIT,
};

/// Event timestamps further back than this are treated as current (tick wrap or clock skew).
const MAX_PLAUSIBLE_EVENT_AGE_MS: u32 = 60_000;

/// When an event stamped with a `GetTickCount` value happened, relative to `now`.
pub(crate) fn occurred_at(event_time_ms: u32, now: Instant) -> Instant {
    let age = (crate::ffi::kbd_hook::current_tick_ms() as u32).wrapping_sub(event_time_ms);
    if age > MAX_PLAUSIBLE_EVENT_AGE_MS {
        return now;
    }
    now.checked_sub(Duration::from_millis(u64::from(age)))
        .unwrap_or(now)
}

/// A running event thread; dropping it stops the loop and runs the teardown on that thread.
pub(crate) struct EventThread {
    thread_id: u32,
    join: Option<JoinHandle<()>>,
}

impl EventThread {
    /// Spawns `name`, runs `install` on it (returning the state `teardown` later receives), then
    /// pumps messages until dropped. Fails when the thread cannot start or `install` fails.
    pub(crate) fn start<S, I, T>(name: &str, install: I, teardown: T) -> Result<Self, PlatformError>
    where
        S: 'static,
        I: FnOnce() -> Result<S, PlatformError> + Send + 'static,
        T: FnOnce(S) + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, PlatformError>>(1);
        let label = name.to_owned();
        let join = thread::Builder::new()
            .name(label.clone())
            .spawn(move || {
                let mut msg = MSG::default();
                // SAFETY: `PM_NOREMOVE` only materializes this thread's message queue.
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                let state = match install() {
                    Ok(state) => state,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                // SAFETY: No preconditions.
                let tid = unsafe { GetCurrentThreadId() };
                let _ = ready_tx.send(Ok(tid));
                loop {
                    // SAFETY: Blocks until a message or `WM_QUIT` arrives for this thread.
                    let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                    if res.0 <= 0 {
                        break;
                    }
                    // SAFETY: Dispatches to window procedures owned by this thread, if any.
                    unsafe {
                        let _ = DispatchMessageW(&msg);
                    }
                }
                teardown(state);
            })
            .map_err(|err| PlatformError::window(format!("spawn {label} thread failed: {err}")))?;
        match ready_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                join: Some(join),
            }),
            Ok(Err(err)) => {
                let _ = join.join();
                Err(err)
            }
            Err(_) => {
                let _ = join.join();
                Err(PlatformError::window(format!(
                    "{name} thread exited before it was ready"
                )))
            }
        }
    }
}

impl Drop for EventThread {
    fn drop(&mut self) {
        // SAFETY: `thread_id` belongs to the live event thread, whose queue exists.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(join) = self.join.take()
            && join.thread().id() != thread::current().id()
        {
            let _ = join.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_age_is_recovered_from_the_tick_stamp_and_implausible_ages_clamp_to_now() {
        let now = Instant::now();
        let tick = crate::ffi::kbd_hook::current_tick_ms() as u32;
        let earlier = occurred_at(tick.wrapping_sub(250), now);
        let age = now.duration_since(earlier);
        assert!(age >= Duration::from_millis(240) && age <= Duration::from_millis(400));
        assert_eq!(occurred_at(tick.wrapping_add(5_000), now), now);
    }
}
