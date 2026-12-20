//! Self-healing supervisor for native Wayland data-control clipboard watchers.
//!
//! When a compositor revokes the active `ext-data-control-v1` / `zwlr-data-control-v1`
//! device via `finished`, or the Wayland socket disconnects, this supervisor automatically
//! retries binding a fresh native watcher with bounded backoff and seamlessly fails over to
//! GNOME Shell bridge, XDG Portal Clipboard, or `wl-paste --watch` / polling instead of
//! silently stopping clipboard capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use cbx_platform_shared::{ClipboardWatchSubscription, sleep_interruptible};

use crate::ffi::wayland_mime::NativeWatchExitReason;

const NATIVE_RECONNECT_BACKOFFS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// Supervisor decision after a native Wayland data-control watcher exits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NativeDisconnectAction {
    /// Intentional stop requested by caller; exit supervisor cleanly.
    Stop,
    /// Sleep `backoff` and attempt to re-bind a fresh native Wayland data-control watcher.
    RetryNative { backoff: Duration },
    /// Exhausted native reconnect budget; transition to fallback watcher backends.
    FailoverToFallback,
}

/// Computes the next recovery action after `reason` given the zero-based `attempt` count.
pub(crate) const fn plan_native_disconnect_recovery(
    reason: NativeWatchExitReason,
    attempt: usize,
) -> NativeDisconnectAction {
    if matches!(reason, NativeWatchExitReason::Stopped) {
        return NativeDisconnectAction::Stop;
    }
    if attempt < NATIVE_RECONNECT_BACKOFFS.len() {
        NativeDisconnectAction::RetryNative {
            backoff: NATIVE_RECONNECT_BACKOFFS[attempt],
        }
    } else {
        NativeDisconnectAction::FailoverToFallback
    }
}

/// Supervised [`ClipboardWatchSubscription`] wrapping a live native Wayland watcher and a
/// lightweight dormant supervisor thread that wakes only when the native watcher exits or
/// `stop()` is called.
pub(crate) struct SupervisedWaylandWatchSubscription {
    stop_flag: Arc<AtomicBool>,
    wake_tx: mpsc::Sender<NativeWatchExitReason>,
    active_sub: Arc<Mutex<Option<Box<dyn ClipboardWatchSubscription>>>>,
    supervisor: Mutex<Option<JoinHandle<()>>>,
}

impl SupervisedWaylandWatchSubscription {
    /// Creates a supervised subscription around an already-started `initial_sub` whose exit
    /// callback delivers terminal [`NativeWatchExitReason`] notifications on `exit_rx`.
    #[cfg(target_os = "linux")]
    pub(crate) fn spawn<RN, FB>(
        initial_sub: Box<dyn ClipboardWatchSubscription>,
        wake_tx: mpsc::Sender<NativeWatchExitReason>,
        exit_rx: mpsc::Receiver<NativeWatchExitReason>,
        reconnect_native: RN,
        start_fallback: FB,
    ) -> Result<Self, std::io::Error>
    where
        RN: FnMut(
                mpsc::Sender<NativeWatchExitReason>,
            ) -> Option<Box<dyn ClipboardWatchSubscription>>
            + Send
            + 'static,
        FB: FnMut() -> Option<Box<dyn ClipboardWatchSubscription>> + Send + 'static,
    {
        Self::spawn_with_backoffs(
            initial_sub,
            wake_tx,
            exit_rx,
            None,
            reconnect_native,
            start_fallback,
        )
    }

    fn spawn_with_backoffs<RN, FB>(
        initial_sub: Box<dyn ClipboardWatchSubscription>,
        wake_tx: mpsc::Sender<NativeWatchExitReason>,
        exit_rx: mpsc::Receiver<NativeWatchExitReason>,
        override_delay: Option<Duration>,
        mut reconnect_native: RN,
        mut start_fallback: FB,
    ) -> Result<Self, std::io::Error>
    where
        RN: FnMut(
                mpsc::Sender<NativeWatchExitReason>,
            ) -> Option<Box<dyn ClipboardWatchSubscription>>
            + Send
            + 'static,
        FB: FnMut() -> Option<Box<dyn ClipboardWatchSubscription>> + Send + 'static,
    {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop_flag);
        let active_sub = Arc::new(Mutex::new(Some(initial_sub)));
        let active_worker = Arc::clone(&active_sub);
        let wake_for_rebind = wake_tx.clone();

        let supervisor = thread::Builder::new()
            .name("cbx-wl-watch-supervisor".to_owned())
            .spawn(move || {
                let mut consecutive_failures = 0usize;
                while let Ok(reason) = exit_rx.recv() {
                    if stop_worker.load(Ordering::Acquire) {
                        break;
                    }
                    if matches!(
                        plan_native_disconnect_recovery(reason, 0),
                        NativeDisconnectAction::Stop
                    ) {
                        break;
                    }

                    // Tear down the dead native watcher handle before reconnecting or failing over.
                    if let Ok(mut slot) = active_worker.lock()
                        && let Some(mut dead) = slot.take()
                    {
                        dead.stop();
                    }

                    #[cfg(target_os = "linux")]
                    tracing::warn!(
                        ?reason,
                        "native Wayland data-control watcher disconnected; attempting recovery"
                    );

                    let mut recovered = false;
                    loop {
                        if stop_worker.load(Ordering::Acquire) {
                            return;
                        }
                        match plan_native_disconnect_recovery(reason, consecutive_failures) {
                            NativeDisconnectAction::Stop => return,
                            NativeDisconnectAction::FailoverToFallback => break,
                            NativeDisconnectAction::RetryNative { backoff } => {
                                consecutive_failures += 1;
                                let delay = override_delay.unwrap_or(backoff);
                                if !delay.is_zero() {
                                    sleep_interruptible(
                                        &stop_worker,
                                        delay.as_millis().min(u64::MAX as u128) as u64,
                                    );
                                }
                                if stop_worker.load(Ordering::Acquire) {
                                    return;
                                }
                                if let Some(next_native) =
                                    reconnect_native(wake_for_rebind.clone())
                                {
                                    if let Ok(mut slot) = active_worker.lock() {
                                        if stop_worker.load(Ordering::Acquire) {
                                            let mut cancel = next_native;
                                            cancel.stop();
                                            return;
                                        }
                                        *slot = Some(next_native);
                                    }
                                    consecutive_failures = 0;
                                    recovered = true;
                                    #[cfg(target_os = "linux")]
                                    tracing::info!(
                                        "reconnected native Wayland data-control watcher"
                                    );
                                    break;
                                }
                            }
                        }
                    }

                    if recovered {
                        continue;
                    }

                    if stop_worker.load(Ordering::Acquire) {
                        return;
                    }

                    if let Some(fallback_sub) = start_fallback() {
                        if let Ok(mut slot) = active_worker.lock() {
                            if stop_worker.load(Ordering::Acquire) {
                                let mut cancel = fallback_sub;
                                cancel.stop();
                                return;
                            }
                            *slot = Some(fallback_sub);
                        }
                        #[cfg(target_os = "linux")]
                        tracing::warn!(
                            "native Wayland data-control reconnect exhausted; switched to fallback watcher"
                        );
                    } else {
                        #[cfg(target_os = "linux")]
                        tracing::error!(
                            "native Wayland data-control disconnected and no fallback watcher succeeded"
                        );
                    }
                    break;
                }
            })?;

        Ok(Self {
            stop_flag,
            wake_tx,
            active_sub,
            supervisor: Mutex::new(Some(supervisor)),
        })
    }
}

impl ClipboardWatchSubscription for SupervisedWaylandWatchSubscription {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        let _ = self.wake_tx.send(NativeWatchExitReason::Stopped);
        if let Ok(mut slot) = self.active_sub.lock()
            && let Some(mut sub) = slot.take()
        {
            sub.stop();
        }
        if let Ok(mut handle_slot) = self.supervisor.lock()
            && let Some(handle) = handle_slot.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for SupervisedWaylandWatchSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    struct FakeSub {
        stopped: Arc<AtomicUsize>,
    }

    impl ClipboardWatchSubscription for FakeSub {
        fn stop(&mut self) {
            self.stopped.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[test]
    fn property_disconnect_recovery_plan_respects_stop_retry_budget_and_failover() {
        for attempt in 0..8 {
            assert_eq!(
                plan_native_disconnect_recovery(NativeWatchExitReason::Stopped, attempt),
                NativeDisconnectAction::Stop
            );
        }
        for reason in [
            NativeWatchExitReason::Finished,
            NativeWatchExitReason::SocketError,
            NativeWatchExitReason::ProtocolError,
        ] {
            for (attempt, &expected_backoff) in NATIVE_RECONNECT_BACKOFFS.iter().enumerate() {
                assert_eq!(
                    plan_native_disconnect_recovery(reason, attempt),
                    NativeDisconnectAction::RetryNative {
                        backoff: expected_backoff,
                    }
                );
            }
            assert_eq!(
                plan_native_disconnect_recovery(reason, NATIVE_RECONNECT_BACKOFFS.len()),
                NativeDisconnectAction::FailoverToFallback
            );
        }
    }

    #[test]
    fn counterexample_finished_event_reconnects_native_and_fails_over_when_rebind_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let stopped = Arc::new(AtomicUsize::new(0));
        let reconnect_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));

        let (tx, rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel::<()>();

        let reconnect_counter = Arc::clone(&reconnect_calls);
        let fallback_counter = Arc::clone(&fallback_calls);
        let stopped_for_reconnect = Arc::clone(&stopped);
        let stopped_for_fallback = Arc::clone(&stopped);

        let mut sup = SupervisedWaylandWatchSubscription::spawn_with_backoffs(
            Box::new(FakeSub {
                stopped: Arc::clone(&stopped),
            }),
            tx.clone(),
            rx,
            Some(Duration::ZERO),
            move |next_tx| {
                let n = reconnect_counter.fetch_add(1, Ordering::AcqRel);
                if n == 0 {
                    // First disconnect recovers natively, then immediately disconnects again to
                    // exercise fallback failover once reconnects fail.
                    let _ = next_tx.send(NativeWatchExitReason::SocketError);
                    Some(Box::new(FakeSub {
                        stopped: Arc::clone(&stopped_for_reconnect),
                    }))
                } else {
                    None
                }
            },
            move || {
                fallback_counter.fetch_add(1, Ordering::AcqRel);
                let _ = done_tx.send(());
                Some(Box::new(FakeSub {
                    stopped: Arc::clone(&stopped_for_fallback),
                }))
            },
        )?;

        tx.send(NativeWatchExitReason::Finished)?;
        done_rx.recv_timeout(Duration::from_secs(2))?;

        // 1 successful reconnect + 3 failed reconnect attempts -> 1 fallback activation.
        assert_eq!(reconnect_calls.load(Ordering::Acquire), 4);
        assert_eq!(fallback_calls.load(Ordering::Acquire), 1);

        sup.stop();
        assert!(stopped.load(Ordering::Acquire) >= 3);
        Ok(())
    }

    #[test]
    fn counterexample_explicit_stop_never_triggers_reconnect_or_fallback()
    -> Result<(), Box<dyn std::error::Error>> {
        let stopped = Arc::new(AtomicUsize::new(0));
        let reconnect_calls = Arc::new(AtomicUsize::new(0));
        let fallback_calls = Arc::new(AtomicUsize::new(0));

        let (tx, rx) = mpsc::channel();
        let rc = Arc::clone(&reconnect_calls);
        let fc = Arc::clone(&fallback_calls);

        let mut sup = SupervisedWaylandWatchSubscription::spawn_with_backoffs(
            Box::new(FakeSub {
                stopped: Arc::clone(&stopped),
            }),
            tx,
            rx,
            Some(Duration::ZERO),
            move |_| {
                rc.fetch_add(1, Ordering::AcqRel);
                None
            },
            move || {
                fc.fetch_add(1, Ordering::AcqRel);
                None
            },
        )?;

        sup.stop();
        assert_eq!(reconnect_calls.load(Ordering::Acquire), 0);
        assert_eq!(fallback_calls.load(Ordering::Acquire), 0);
        assert_eq!(stopped.load(Ordering::Acquire), 1);
        Ok(())
    }
}
