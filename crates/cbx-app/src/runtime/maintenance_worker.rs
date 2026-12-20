//! Event-driven background maintenance worker for single-process desktop hosts.
//!
//! Replaces fixed 280ms polling (`12,857` wakeups/hour) with a channel-backed minimum-deadline
//! wait across single-instance wakeup fallback, confidential clipboard scrubbing, vault idle
//! expiration, active OTP expiry, and periodic retention/WAL/cache sweeps.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cbx_engine::CoreEngineActor;
use cbx_model::{AppConfig, SingleInstanceWakeup};
use cbx_platform::{
    PlatformBundle, clear_stale_single_instance_wakeup, poll_single_instance_wakeup,
};

use crate::daemon::shared::should_poll_wakeup_fallback;
use crate::daemon::state::{RetentionPruneReason, RetentionPruneTracker};
use crate::host::background_workers::prune_transient_disk_caches;
use crate::host::confidential_scrubber::ConfidentialClipboardScrubber;
use crate::runtime::{UiEvent, UiWakeupSlot, trigger_ui_wakeup};

const WAKEUP_SIGNAL_FALLBACK_POLL: Duration = Duration::from_millis(280);
const VAULT_TIMEOUT_SWEEP_INTERVAL: Duration = Duration::from_secs(2);
const OTP_SWEEP_INTERVAL: Duration = Duration::from_secs(5);
const MIN_EVENT_WAIT: Duration = Duration::from_millis(10);

/// Coalesced wakeup signal prompting the maintenance loop to recompute its earliest deadline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MaintenanceSignal {
    ClipboardWritten,
    ScrubberArmed,
    ConfigChanged,
}

/// Snapshot of active timer deadlines passed into [`compute_maintenance_wait`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct MaintenanceWaitInputs {
    pub(crate) has_native_wakeup_listener: bool,
    pub(crate) next_retention_in: Duration,
    pub(crate) next_scrubber_in: Option<Duration>,
    pub(crate) next_vault_sweep_in: Option<Duration>,
    pub(crate) next_otp_sweep_in: Option<Duration>,
}

/// Computes the shortest safe sleep interval before the next maintenance action becomes due.
pub(crate) fn compute_maintenance_wait(inputs: MaintenanceWaitInputs) -> Duration {
    let mut wait = inputs.next_retention_in;
    if should_poll_wakeup_fallback(inputs.has_native_wakeup_listener) {
        wait = wait.min(WAKEUP_SIGNAL_FALLBACK_POLL);
    }
    if let Some(d) = inputs.next_scrubber_in {
        wait = wait.min(d);
    }
    if let Some(d) = inputs.next_vault_sweep_in {
        wait = wait.min(d);
    }
    if let Some(d) = inputs.next_otp_sweep_in {
        wait = wait.min(d);
    }
    wait.max(MIN_EVENT_WAIT)
}

pub(crate) struct MaintenanceDeps {
    pub(crate) platform: Arc<PlatformBundle>,
    pub(crate) engine: CoreEngineActor,
    pub(crate) config: Arc<ArcSwap<AppConfig>>,
    pub(crate) confidential_scrubber: ConfidentialClipboardScrubber,
    pub(crate) data_dir: PathBuf,
    pub(crate) has_native_wakeup_listener: bool,
    pub(crate) writes_since_prune: Arc<AtomicUsize>,
    pub(crate) ui_tx: Sender<UiEvent>,
    pub(crate) ui_wakeup: UiWakeupSlot,
}

impl Clone for MaintenanceDeps {
    fn clone(&self) -> Self {
        Self {
            platform: Arc::clone(&self.platform),
            engine: self.engine.clone(),
            config: Arc::clone(&self.config),
            confidential_scrubber: self.confidential_scrubber.clone(),
            data_dir: self.data_dir.clone(),
            has_native_wakeup_listener: self.has_native_wakeup_listener,
            writes_since_prune: Arc::clone(&self.writes_since_prune),
            ui_tx: self.ui_tx.clone(),
            ui_wakeup: Arc::clone(&self.ui_wakeup),
        }
    }
}

/// Self-healing supervisor handle for the single-process background maintenance worker.
///
/// If initial thread creation fails (e.g. transient `EAGAIN`) or the worker thread exits, any
/// subsequent maintenance signal (`ScrubberArmed`, `ClipboardWritten`, `ConfigChanged`) respawns
/// the maintenance loop in-process so confidential clipboard scrubbing, vault lock timeouts, and
/// retention sweeps recover without requiring a restart.
#[derive(Clone, Default)]
pub(crate) struct MaintenanceWorkerHandle {
    deps: Arc<Mutex<Option<MaintenanceDeps>>>,
    tx: Arc<Mutex<Option<Sender<MaintenanceSignal>>>>,
}

impl MaintenanceWorkerHandle {
    pub(crate) fn new_unattached() -> Self {
        Self::default()
    }

    pub(crate) fn attach_and_start(&self, deps: MaintenanceDeps) {
        self.attach_and_start_with(deps, default_spawn_maintenance_thread);
    }

    fn attach_and_start_with<F>(&self, deps: MaintenanceDeps, spawn_worker: F)
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        if let Ok(mut slot) = self.deps.lock() {
            *slot = Some(deps.clone());
        }
        let (tx, rx) = mpsc::channel();
        if let Err(err) = spawn_event_driven_maintenance_with(deps, rx, spawn_worker) {
            tracing::warn!(error = %err, "failed to spawn background maintenance worker thread");
            return;
        }
        if let Ok(mut slot) = self.tx.lock() {
            *slot = Some(tx);
        }
    }

    /// Ensures the maintenance worker thread is running before arming security-critical timers
    /// such as the 30-second confidential clipboard scrubber, respawning on demand if needed.
    pub(crate) fn ensure_running(&self) -> Result<(), std::io::Error> {
        self.ensure_running_with(default_spawn_maintenance_thread)
    }

    pub(crate) fn ensure_running_with<F>(&self, spawn_worker: F) -> Result<(), std::io::Error>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        let mut slot = self
            .tx
            .lock()
            .map_err(|_| std::io::Error::other("maintenance worker lock poisoned"))?;
        if slot.is_some() {
            return Ok(());
        }
        let Some(deps) = self.deps.lock().ok().and_then(|g| g.clone()) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotConnected,
                "maintenance worker not attached",
            ));
        };
        let (tx, rx) = mpsc::channel();
        spawn_event_driven_maintenance_with(deps, rx, spawn_worker)?;
        *slot = Some(tx);
        Ok(())
    }

    pub(crate) fn send(&self, signal: MaintenanceSignal) -> bool {
        self.send_with(signal, default_spawn_maintenance_thread)
    }

    pub(crate) fn send_with<F>(&self, signal: MaintenanceSignal, spawn_worker: F) -> bool
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        if let Ok(mut slot) = self.tx.lock()
            && let Some(existing) = slot.as_ref()
        {
            if existing.send(signal).is_ok() {
                return true;
            }
            *slot = None;
        }
        let Some(deps) = self.deps.lock().ok().and_then(|g| g.clone()) else {
            return false;
        };
        let (tx, rx) = mpsc::channel();
        match spawn_event_driven_maintenance_with(deps, rx, spawn_worker) {
            Ok(()) => {
                let delivered = tx.send(signal).is_ok();
                if delivered && let Ok(mut slot) = self.tx.lock() {
                    *slot = Some(tx);
                }
                delivered
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    ?signal,
                    "failed to respawn background maintenance worker thread"
                );
                false
            }
        }
    }
}

fn default_spawn_maintenance_thread(task: Box<dyn FnOnce() + Send>) -> std::io::Result<()> {
    thread::Builder::new()
        .name("clipboardx-maintenance".to_owned())
        .spawn(task)
        .map(|_| ())
}

/// Spawns the event-driven maintenance loop. Returns `Err` if OS thread creation fails.
fn spawn_event_driven_maintenance_with<F>(
    deps: MaintenanceDeps,
    wake_rx: Receiver<MaintenanceSignal>,
    spawn_worker: F,
) -> std::io::Result<()>
where
    F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
{
    let MaintenanceDeps {
        platform,
        engine,
        config,
        confidential_scrubber,
        data_dir,
        has_native_wakeup_listener,
        writes_since_prune,
        ui_tx,
        ui_wakeup,
    } = deps;
    clear_stale_single_instance_wakeup(&data_dir);
    let task: Box<dyn FnOnce() + Send> = Box::new(move || {
        let start = Instant::now();
        let mut retention_tracker = RetentionPruneTracker::new(start);
        let mut last_vault_sweep = start;
        let mut last_otp_sweep = start;
        let mut otp_sweep_armed = config.load().portable.auto_expire_otp_seconds > 0
            && engine.has_active_otp_items().unwrap_or(false);

        loop {
            let now_wait = Instant::now();
            let cfg_snap = config.load();
            let max_items_enabled = cfg_snap.portable.retention.max_items > 0;
            let vault_unlocked = engine.snapshot_handle().load().vault_unlocked;
            let otp_enabled = cfg_snap.portable.auto_expire_otp_seconds > 0;

            let next_vault_sweep_in = vault_unlocked.then(|| {
                VAULT_TIMEOUT_SWEEP_INTERVAL
                    .saturating_sub(now_wait.saturating_duration_since(last_vault_sweep))
            });
            let next_otp_sweep_in = (otp_enabled && otp_sweep_armed).then(|| {
                OTP_SWEEP_INTERVAL
                    .saturating_sub(now_wait.saturating_duration_since(last_otp_sweep))
            });
            let wait = compute_maintenance_wait(MaintenanceWaitInputs {
                has_native_wakeup_listener,
                next_retention_in: retention_tracker.next_due_in(now_wait, max_items_enabled),
                next_scrubber_in: confidential_scrubber.time_until_due(now_wait),
                next_vault_sweep_in,
                next_otp_sweep_in,
            });

            match wake_rx.recv_timeout(wait) {
                Ok(sig) => {
                    apply_signal(
                        sig,
                        &engine,
                        &config,
                        &mut retention_tracker,
                        &mut otp_sweep_armed,
                    );
                    while let Ok(extra) = wake_rx.try_recv() {
                        apply_signal(
                            extra,
                            &engine,
                            &config,
                            &mut retention_tracker,
                            &mut otp_sweep_armed,
                        );
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }

            let now = Instant::now();
            let _ = confidential_scrubber.poll_and_scrub_due(&platform);

            if should_poll_wakeup_fallback(has_native_wakeup_listener)
                && let Some(signal) = poll_single_instance_wakeup(&data_dir)
            {
                let ev = match signal {
                    SingleInstanceWakeup::Toggle => UiEvent::TogglePanelFromCli,
                    SingleInstanceWakeup::Wake => UiEvent::ActivateExistingInstance,
                    SingleInstanceWakeup::PasteSlot(slot) => UiEvent::QuickPasteSlotFromCli(slot),
                };
                let _ = ui_tx.send(ev);
                trigger_ui_wakeup(&ui_wakeup);
            }

            if engine.snapshot_handle().load().vault_unlocked
                && now.saturating_duration_since(last_vault_sweep) >= VAULT_TIMEOUT_SWEEP_INTERVAL
            {
                last_vault_sweep = now;
                if let Ok(true) = engine.expire_vault_if_timed_out() {
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
            }

            let newly_written = writes_since_prune.swap(0, Ordering::AcqRel);
            let cfg_now = config.load();
            let otp_ttl = cfg_now.portable.auto_expire_otp_seconds;
            if newly_written > 0 {
                retention_tracker.record_writes(newly_written);
                if otp_ttl > 0 {
                    otp_sweep_armed = engine.has_active_otp_items().unwrap_or(true);
                }
            }

            if otp_ttl > 0
                && otp_sweep_armed
                && now.saturating_duration_since(last_otp_sweep) >= OTP_SWEEP_INTERVAL
            {
                last_otp_sweep = now;
                if let Ok(burned) = engine.purge_expired_otp()
                    && burned > 0
                {
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                otp_sweep_armed = engine.has_active_otp_items().unwrap_or(true);
            }

            let max_items_now = cfg_now.portable.retention.max_items > 0;
            if let Some(reason) = retention_tracker.due_reason(now, max_items_now) {
                match engine.prune_retention() {
                    Ok(pruned) => {
                        retention_tracker.mark_completed(now, reason);
                        if pruned > 0 {
                            let _ = ui_tx.send(UiEvent::HistoryUpdated);
                            trigger_ui_wakeup(&ui_wakeup);
                        }
                        if reason == RetentionPruneReason::PeriodicMaintenance {
                            let _ =
                                prune_transient_disk_caches(&data_dir, &data_dir.join("updates"));
                            engine.checkpoint_wal_passive();
                            platform.system.trim_allocator_caches();
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            ?reason,
                            "background retention prune failed; scheduling retry"
                        );
                        retention_tracker.mark_failed(now);
                    }
                }
            }
        }
    });
    spawn_worker(task)
}

fn apply_signal(
    sig: MaintenanceSignal,
    engine: &CoreEngineActor,
    config: &Arc<ArcSwap<AppConfig>>,
    retention_tracker: &mut RetentionPruneTracker,
    otp_sweep_armed: &mut bool,
) {
    match sig {
        MaintenanceSignal::ClipboardWritten => {
            if config.load().portable.auto_expire_otp_seconds > 0 {
                *otp_sweep_armed = engine.has_active_otp_items().unwrap_or(true);
            }
        }
        MaintenanceSignal::ConfigChanged => {
            retention_tracker.force_startup_or_config_sweep();
            *otp_sweep_armed = config.load().portable.auto_expire_otp_seconds > 0
                && engine.has_active_otp_items().unwrap_or(true);
        }
        MaintenanceSignal::ScrubberArmed => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_maintenance_wait_sleeps_full_retention_interval_when_idle_with_native_wakeup() {
        let wait = compute_maintenance_wait(MaintenanceWaitInputs {
            has_native_wakeup_listener: true,
            next_retention_in: Duration::from_secs(60),
            next_scrubber_in: None,
            next_vault_sweep_in: None,
            next_otp_sweep_in: None,
        });
        assert_eq!(wait, Duration::from_secs(60));
    }

    #[test]
    fn compute_maintenance_wait_picks_earliest_active_deadline_and_caps_fallback_poll() {
        let fallback = compute_maintenance_wait(MaintenanceWaitInputs {
            has_native_wakeup_listener: false,
            next_retention_in: Duration::from_secs(60),
            next_scrubber_in: Some(Duration::from_secs(10)),
            next_vault_sweep_in: None,
            next_otp_sweep_in: None,
        });
        assert_eq!(fallback, WAKEUP_SIGNAL_FALLBACK_POLL);

        let scrubber = compute_maintenance_wait(MaintenanceWaitInputs {
            has_native_wakeup_listener: true,
            next_retention_in: Duration::from_secs(60),
            next_scrubber_in: Some(Duration::from_secs(3)),
            next_vault_sweep_in: Some(Duration::from_secs(2)),
            next_otp_sweep_in: Some(Duration::from_secs(5)),
        });
        assert_eq!(scrubber, Duration::from_secs(2));
    }

    #[test]
    fn counterexample_maintenance_handle_respawns_on_scrubber_armed_after_initial_spawn_failure() {
        let _guard = crate::headless_ui_tests::acquire_headless_ui_test_lock();
        let dir = crate::headless_ui_tests::IsolatedTestDir::new("maint_respawn_scrubber");
        let Ok(rt) = crate::runtime::AppRuntime::new_for_headless_ui_test(dir.path()) else {
            return;
        };
        let scrubber = ConfidentialClipboardScrubber::new();
        let (ui_tx, _ui_rx) = mpsc::channel();
        let deps = MaintenanceDeps {
            platform: Arc::clone(&rt.platform),
            engine: rt.engine.clone(),
            config: Arc::clone(&rt.config),
            confidential_scrubber: scrubber.clone(),
            data_dir: rt.data_dir.clone(),
            has_native_wakeup_listener: true,
            writes_since_prune: Arc::new(AtomicUsize::new(0)),
            ui_tx,
            ui_wakeup: Arc::clone(&rt.ui_wakeup),
        };

        let handle = MaintenanceWorkerHandle::new_unattached();
        // 1. Initial startup spawn fails with EAGAIN -> no live worker channel yet.
        handle.attach_and_start_with(deps, |_task| {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "EAGAIN",
            ))
        });
        assert!(handle.tx.lock().is_ok_and(|slot| slot.is_none()));

        // 2. Subsequent ScrubberArmed signal self-heals and spawns the real maintenance thread.
        scrubber.arm("synthetic-secret-token", None);
        assert!(handle.send(MaintenanceSignal::ScrubberArmed));
        assert!(handle.tx.lock().is_ok_and(|slot| slot.is_some()));

        rt.shutdown_gracefully();
        rt.engine.shutdown();
    }

    #[test]
    fn counterexample_ensure_running_fails_closed_when_maintenance_spawn_keeps_failing() {
        let _guard = crate::headless_ui_tests::acquire_headless_ui_test_lock();
        let dir = crate::headless_ui_tests::IsolatedTestDir::new("maint_fail_closed");
        let Ok(rt) = crate::runtime::AppRuntime::new_for_headless_ui_test(dir.path()) else {
            return;
        };
        let scrubber = ConfidentialClipboardScrubber::new();
        let (ui_tx, _ui_rx) = mpsc::channel();
        let deps = MaintenanceDeps {
            platform: Arc::clone(&rt.platform),
            engine: rt.engine.clone(),
            config: Arc::clone(&rt.config),
            confidential_scrubber: scrubber,
            data_dir: rt.data_dir.clone(),
            has_native_wakeup_listener: true,
            writes_since_prune: Arc::new(AtomicUsize::new(0)),
            ui_tx,
            ui_wakeup: Arc::clone(&rt.ui_wakeup),
        };

        let handle = MaintenanceWorkerHandle::new_unattached();
        handle.attach_and_start_with(deps, |_task| {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "EAGAIN",
            ))
        });

        // Persistent EAGAIN: ensure_running_with must return Err so confidential write aborts
        // before touching the OS clipboard.
        let blocked = handle.ensure_running_with(|_task| {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "EAGAIN",
            ))
        });
        assert!(
            matches!(blocked, Err(ref err) if err.kind() == std::io::ErrorKind::WouldBlock),
            "persistent spawn failure must reject confidential write precondition"
        );
        assert!(handle.tx.lock().is_ok_and(|slot| slot.is_none()));

        // Control: once thread creation recovers, ensure_running succeeds and arms the worker.
        assert!(handle.ensure_running().is_ok());
        assert!(handle.tx.lock().is_ok_and(|slot| slot.is_some()));

        rt.shutdown_gracefully();
        rt.engine.shutdown();
    }
}
