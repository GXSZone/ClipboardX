//! Event-driven, zero-idle-poll E2EE WebDAV background synchronization worker for single-process
//! desktop hosts.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use cbx_engine::CoreEngineActor;
use cbx_model::AppConfig;
use cbx_platform::PlatformBundle;

use crate::host::storage_worker::SyncCredentialsStore;

use super::{ModalDialogGuard, UiEvent, UiWakeupSlot, trigger_ui_wakeup};

/// Event-driven wakeup signal delivered to the single-process WebDAV auto-sync worker so the
/// thread sleeps indefinitely (`0` wakeups/hour) when disabled or idle in `OnDemand` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoSyncSignal {
    LocalMutation,
    SummonPull,
    ConfigChanged,
    ManualSyncCompleted {
        succeeded: bool,
        rate_limit_secs: Option<u64>,
    },
}

pub(super) struct PeriodicWebDavSyncDeps {
    pub(super) platform: Arc<PlatformBundle>,
    pub(super) engine: CoreEngineActor,
    pub(super) config: Arc<ArcSwap<AppConfig>>,
    pub(super) data_dir: PathBuf,
    pub(super) sync_credentials: SyncCredentialsStore,
    pub(super) sync_in_flight_depth: Arc<AtomicUsize>,
    pub(super) last_sync_status: Arc<Mutex<Option<cbx_sync::WebDavSyncStatusRecord>>>,
    pub(super) wake_rx: std::sync::mpsc::Receiver<AutoSyncSignal>,
    pub(super) ui_tx: Sender<UiEvent>,
    pub(super) ui_wakeup: UiWakeupSlot,
}

fn current_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Records a structured error into the shared WebDAV sync status cache and on-disk status file
/// when the background auto-sync worker cannot be started or has disconnected while WebDAV sync
/// is enabled, preventing the UI from displaying a stale prior success state.
pub(super) fn record_auto_sync_worker_unavailable(
    data_dir: &std::path::Path,
    last_sync_status: &Arc<Mutex<Option<cbx_sync::WebDavSyncStatusRecord>>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    trigger: cbx_sync::WebDavSyncTrigger,
    reason: &str,
) {
    let err = cbx_sync::SyncError::Transport(reason.to_owned());
    let prev = last_sync_status.lock().ok().and_then(|g| g.clone());
    let outcome = cbx_sync::persist_webdav_sync_outcome(
        data_dir,
        prev.as_ref(),
        current_unix_ms(),
        trigger,
        Err(&err),
    );
    if let Some(ref persist_err) = outcome.persist_error {
        tracing::warn!(error = %persist_err, "failed to persist auto-sync unavailable status");
    }
    if let Ok(mut slot) = last_sync_status.lock() {
        *slot = Some(outcome.record);
    }
    let _ = ui_tx.send(UiEvent::UpdateStateChanged);
    trigger_ui_wakeup(ui_wakeup);
}

/// Runs event-driven, zero-idle-poll E2EE WebDAV background synchronization in single-process
/// desktop mode whenever `webdav_sync_enabled` is enabled.
///
/// Sleeps on `wake_rx.recv()` (`0` wakeups/hour) when sync is disabled, unconfigured, or set to
/// `OnDemand` with no queued summon pull, caches loaded credentials in `Zeroizing` memory until
/// `ConfigChanged`, and avoids waking hidden UI windows on silent no-op sync cycles.
pub(super) fn spawn_periodic_webdav_sync(deps: PeriodicWebDavSyncDeps) {
    spawn_periodic_webdav_sync_with(deps, |task| {
        thread::Builder::new()
            .name("clipboardx-auto-sync".to_owned())
            .spawn(task)
            .map(|_| ())
    });
}

fn spawn_periodic_webdav_sync_with<F>(deps: PeriodicWebDavSyncDeps, spawn_worker: F)
where
    F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
{
    let PeriodicWebDavSyncDeps {
        platform,
        engine,
        config,
        data_dir,
        sync_credentials,
        sync_in_flight_depth,
        last_sync_status,
        wake_rx,
        ui_tx,
        ui_wakeup,
    } = deps;
    let config_on_err = Arc::clone(&config);
    let data_dir_on_err = data_dir.clone();
    let status_on_err = Arc::clone(&last_sync_status);
    let ui_tx_on_err = ui_tx.clone();
    let ui_wakeup_on_err = Arc::clone(&ui_wakeup);
    let task: Box<dyn FnOnce() + Send> = Box::new(move || {
        let init_cfg = config.load();
        let mut scheduler = cbx_model::AutoWebDavSyncScheduler::new(
            Instant::now(),
            init_cfg.local.webdav_sync_cadence,
        );
        let mut was_enabled = init_cfg.local.webdav_sync_enabled;
        let mut last_cadence = init_cfg.local.webdav_sync_cadence;
        let mut last_seen_revision = engine.snapshot_handle().load().revision;
        let mut creds_loaded = false;
        let mut cached_creds: Option<cbx_storage::StoredSyncCredentialsWithCache> = None;

        loop {
            let now_before_wait = Instant::now();
            let cfg_wait = config.load();
            let wait_due = scheduler.next_due_in(
                now_before_wait,
                cfg_wait.local.webdav_sync_enabled,
                !cfg_wait.local.webdav_endpoint_url.trim().is_empty(),
            );

            let first_sig = match wait_due {
                None => match wake_rx.recv() {
                    Ok(sig) => Some(sig),
                    Err(_) => break,
                },
                Some(dur) if dur.is_zero() => wake_rx.try_recv().ok(),
                Some(dur) => match wake_rx.recv_timeout(dur) {
                    Ok(sig) => Some(sig),
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                },
            };

            let mut summon_requested = false;
            let mut config_changed = false;
            let mut local_mutation_hint = false;
            let mut manual_completed: Option<(bool, Option<u64>)> = None;

            let mut absorb = |sig: AutoSyncSignal| match sig {
                AutoSyncSignal::LocalMutation => local_mutation_hint = true,
                AutoSyncSignal::SummonPull => summon_requested = true,
                AutoSyncSignal::ConfigChanged => config_changed = true,
                AutoSyncSignal::ManualSyncCompleted {
                    succeeded,
                    rate_limit_secs,
                } => manual_completed = Some((succeeded, rate_limit_secs)),
            };
            if let Some(sig) = first_sig {
                absorb(sig);
                while let Ok(more) = wake_rx.try_recv() {
                    absorb(more);
                }
            }

            let now = Instant::now();
            let cfg = config.load();
            let endpoint = cfg.local.webdav_endpoint_url.trim().to_owned();
            let enabled = cfg.local.webdav_sync_enabled;
            let cadence = cfg.local.webdav_sync_cadence;

            if config_changed {
                creds_loaded = false;
                cached_creds = None;
            }
            if enabled && !was_enabled {
                scheduler.arm_soon(now, cadence);
            }
            if !enabled && was_enabled {
                engine.invalidate_sync_session_cache();
                creds_loaded = false;
                cached_creds = None;
            }
            if cadence != last_cadence {
                scheduler.on_cadence_changed(now, cadence);
                last_cadence = cadence;
            }
            was_enabled = enabled;

            if let Some((manual_ok, manual_rl)) = manual_completed {
                last_seen_revision = engine.snapshot_handle().load().revision;
                if !scheduler.is_in_flight() {
                    scheduler.mark_finished_with_backoff(now, manual_ok, manual_rl, cadence);
                }
            }

            if local_mutation_hint {
                let cur_revision = engine.snapshot_handle().load().revision;
                if cur_revision != last_seen_revision {
                    last_seen_revision = cur_revision;
                    if enabled && !endpoint.is_empty() {
                        scheduler.note_local_mutation(now, cadence);
                    }
                }
            }

            if summon_requested {
                let _ = scheduler.request_summon_pull(
                    now,
                    enabled,
                    !endpoint.is_empty(),
                    cfg.local.webdav_pull_on_summon,
                    cadence,
                );
            }

            if !scheduler.should_trigger(now, enabled, !endpoint.is_empty()) {
                continue;
            }
            if sync_in_flight_depth.load(Ordering::Acquire) > 0 {
                // Manual sync is currently active; wait for its completion signal.
                continue;
            }

            if !creds_loaded {
                cached_creds = sync_credentials.load_with_cache().ok().flatten();
                creds_loaded = true;
            }
            let Some((ref webdav_password, ref e2ee_passphrase, ref seeded_key)) = cached_creds
            else {
                let _ = scheduler.mark_started_plan();
                scheduler.mark_finished_with_backoff(Instant::now(), false, None, cadence);
                continue;
            };
            if e2ee_passphrase.is_empty() {
                let _ = scheduler.mark_started_plan();
                scheduler.mark_finished_with_backoff(Instant::now(), false, None, cadence);
                continue;
            }

            let _busy_guard = ModalDialogGuard::acquire(Arc::clone(&sync_in_flight_depth));
            let (trigger_kind, dir_token) = scheduler.mark_started_plan();
            let sync_trigger = match trigger_kind {
                cbx_model::AutoSyncTriggerKind::Periodic => {
                    cbx_sync::WebDavSyncTrigger::AutoPeriodic
                }
                cbx_model::AutoSyncTriggerKind::Mutation => {
                    cbx_sync::WebDavSyncTrigger::AutoMutation
                }
                cbx_model::AutoSyncTriggerKind::PanelSummon => {
                    cbx_sync::WebDavSyncTrigger::PanelSummon
                }
            };
            let direction = match dir_token {
                cbx_model::AutoSyncDirectionToken::PushOnly => cbx_sync::SyncDirection::PushOnly,
                cbx_model::AutoSyncDirectionToken::PullOnly => cbx_sync::SyncDirection::PullOnly,
                cbx_model::AutoSyncDirectionToken::Bidirectional => {
                    cbx_sync::SyncDirection::Bidirectional
                }
            };
            let remote_dir = if cfg.local.webdav_remote_dir.trim().is_empty() {
                "ClipboardX-Sync".to_owned()
            } else {
                cfg.local.webdav_remote_dir.trim().to_owned()
            };
            let prev_had_error = last_sync_status
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|r| r.last_error.is_some()))
                .unwrap_or(false);

            let attempt_ms = current_unix_ms();
            let (succeeded, rate_limit_secs) = match engine.sync_webdav_with_options(
                cbx_engine::WebDavSyncOptions {
                    endpoint_url: endpoint,
                    username: cfg.local.webdav_username.trim().to_owned(),
                    password: webdav_password.clone(),
                    remote_dir,
                    e2ee_passphrase: e2ee_passphrase.clone(),
                    direction,
                    data_dir: &data_dir,
                    seeded_derived_key: seeded_key.clone(),
                },
            ) {
                Ok(exec) if exec.skipped_busy => (true, None),
                Ok(exec) => {
                    if let Some(new_key) = exec.updated_derived_key {
                        let _ = sync_credentials.update_cached_derived_key(Some(&new_key));
                        if let Some((_, _, slot)) = cached_creds.as_mut() {
                            *slot = Some(new_key);
                        }
                    }
                    let report = exec.report;
                    let outcome = cbx_sync::persist_webdav_sync_outcome(
                        &data_dir,
                        None,
                        attempt_ms,
                        sync_trigger,
                        Ok(report),
                    );
                    if let Some(ref persist_err) = outcome.persist_error {
                        tracing::warn!(error = %persist_err, "failed to persist auto-sync status");
                    }
                    let rec = outcome.record;
                    if let Ok(mut slot) = last_sync_status.lock() {
                        *slot = Some(rec);
                    }
                    if report.pulled_events > 0 {
                        last_seen_revision = engine.snapshot_handle().load().revision;
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                        trigger_ui_wakeup(&ui_wakeup);
                    } else if report.pushed_events > 0 || prev_had_error {
                        let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                    (true, None)
                }
                Err(err) => {
                    tracing::debug!(error = %err, "background WebDAV auto-sync attempt skipped");
                    let prev = last_sync_status.lock().ok().and_then(|g| g.clone());
                    let outcome = cbx_sync::persist_webdav_sync_outcome(
                        &data_dir,
                        prev.as_ref(),
                        attempt_ms,
                        sync_trigger,
                        Err(&err),
                    );
                    if let Some(ref persist_err) = outcome.persist_error {
                        tracing::warn!(error = %persist_err, "failed to persist auto-sync failure status");
                    }
                    let rec = outcome.record;
                    let rl_secs = outcome.rate_limit_secs;
                    if let Ok(mut slot) = last_sync_status.lock() {
                        *slot = Some(rec);
                    }
                    let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                    trigger_ui_wakeup(&ui_wakeup);
                    (false, rl_secs)
                }
            };
            drop(_busy_guard);
            platform.system.trim_allocator_caches();
            scheduler.mark_finished_with_backoff(
                Instant::now(),
                succeeded,
                rate_limit_secs,
                cadence,
            );
        }
    });
    if let Err(err) = spawn_worker(task) {
        tracing::warn!(error = %err, "failed to spawn background WebDAV auto-sync worker thread");
        let cfg = config_on_err.load();
        if cfg.local.webdav_sync_enabled && !cfg.local.webdav_endpoint_url.trim().is_empty() {
            record_auto_sync_worker_unavailable(
                &data_dir_on_err,
                &status_on_err,
                &ui_tx_on_err,
                &ui_wakeup_on_err,
                cbx_sync::WebDavSyncTrigger::AutoPeriodic,
                &format!("failed to start auto-sync worker: {err}"),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headless_ui_tests::{IsolatedTestDir, acquire_headless_ui_test_lock};
    use crate::runtime::AppRuntime;

    #[test]
    fn counterexample_auto_sync_spawn_failure_records_error_status_when_enabled() {
        let _guard = acquire_headless_ui_test_lock();
        let dir = IsolatedTestDir::new("auto_sync_spawn_fail");
        let Ok(rt) = AppRuntime::new_for_headless_ui_test(dir.path()) else {
            return;
        };
        rt.update_config(|c| {
            c.local.webdav_sync_enabled = true;
            c.local.webdav_endpoint_url = "https://dav.example.com/remote".to_owned();
        });
        let (_tx, rx) = std::sync::mpsc::channel();
        let (ui_tx, ui_rx) = std::sync::mpsc::channel();
        spawn_periodic_webdav_sync_with(
            PeriodicWebDavSyncDeps {
                platform: Arc::clone(&rt.platform),
                engine: rt.engine.clone(),
                config: Arc::clone(&rt.config),
                data_dir: rt.data_dir.clone(),
                sync_credentials: rt.sync_credentials.clone(),
                sync_in_flight_depth: Arc::clone(&rt.sync_in_flight_depth),
                last_sync_status: Arc::clone(&rt.last_webdav_sync_status),
                wake_rx: rx,
                ui_tx,
                ui_wakeup: Arc::clone(&rt.ui_wakeup),
            },
            |_task| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "EAGAIN",
                ))
            },
        );

        let snap = rt.webdav_sync_ui_snapshot();
        assert!(
            snap.last_status
                .as_ref()
                .and_then(|s| s.last_error.as_deref())
                .is_some_and(|msg| msg.contains("EAGAIN")),
            "auto-sync spawn failure must surface error in UI snapshot, got: {snap:?}"
        );
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::UpdateStateChanged)));

        rt.shutdown_gracefully();
        rt.engine.shutdown();
    }

    #[test]
    fn counterexample_panel_summon_surfaces_error_when_auto_sync_channel_disconnected() {
        let _guard = acquire_headless_ui_test_lock();
        let dir = IsolatedTestDir::new("auto_sync_summon_disconnected");
        let Ok(rt) = AppRuntime::new_for_headless_ui_test(dir.path()) else {
            return;
        };
        rt.update_config(|c| {
            c.local.webdav_sync_enabled = true;
            c.local.webdav_pull_on_summon = true;
            c.local.webdav_endpoint_url = "https://dav.example.com/remote".to_owned();
        });
        let (tx, rx) = std::sync::mpsc::channel();
        drop(rx);

        rt.notify_panel_summoned_for_sync_via(&tx);
        let snap = rt.webdav_sync_ui_snapshot();
        assert!(
            snap.last_status
                .as_ref()
                .and_then(|s| s.last_error.as_deref())
                .is_some_and(|msg| msg.contains("auto-sync worker unavailable")),
            "summon pull with dead auto-sync channel must record error status, got: {snap:?}"
        );

        rt.shutdown_gracefully();
        rt.engine.shutdown();
    }
}
