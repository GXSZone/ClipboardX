//! Event-driven background maintenance worker for single-process desktop hosts.
//!
//! Replaces fixed 280ms polling (`12,857` wakeups/hour) with a channel-backed minimum-deadline
//! wait across single-instance wakeup fallback, confidential clipboard scrubbing, vault idle
//! expiration, active OTP expiry, and periodic retention/WAL/cache sweeps.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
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
    pub(crate) wake_rx: Receiver<MaintenanceSignal>,
    pub(crate) ui_tx: Sender<UiEvent>,
    pub(crate) ui_wakeup: UiWakeupSlot,
}

/// Spawns the event-driven maintenance loop. Returns immediately if thread creation fails.
pub(crate) fn spawn_event_driven_maintenance(deps: MaintenanceDeps) {
    let MaintenanceDeps {
        platform,
        engine,
        config,
        confidential_scrubber,
        data_dir,
        has_native_wakeup_listener,
        writes_since_prune,
        wake_rx,
        ui_tx,
        ui_wakeup,
    } = deps;
    clear_stale_single_instance_wakeup(&data_dir);
    let _ = thread::Builder::new()
        .name("clipboardx-maintenance".to_owned())
        .spawn(move || {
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
                        SingleInstanceWakeup::PasteSlot(slot) => {
                            UiEvent::QuickPasteSlotFromCli(slot)
                        }
                    };
                    let _ = ui_tx.send(ev);
                    trigger_ui_wakeup(&ui_wakeup);
                }

                if engine.snapshot_handle().load().vault_unlocked
                    && now.saturating_duration_since(last_vault_sweep)
                        >= VAULT_TIMEOUT_SWEEP_INTERVAL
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
                    otp_sweep_armed = engine.has_active_otp_items().unwrap_or(false);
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
                                let _ = prune_transient_disk_caches(
                                    &data_dir,
                                    &data_dir.join("updates"),
                                );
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
                && engine.has_active_otp_items().unwrap_or(false);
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
}
