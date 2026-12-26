//! Event-driven, zero-idle-poll E2EE WebDAV background synchronization worker for single-process
//! desktop hosts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use cbx_domain::AppConfig;
use cbx_engine::CoreEngineActor;
use cbx_platform::PlatformBundle;

use crate::host::storage_worker::SyncCredentialsStore;

use super::worker_supervisor::SelfHealingActor;
use super::{ModalDialogGuard, UiEvent, UiWakeupSlot, trigger_ui_wakeup};

/// Event-driven wakeup signal delivered to the single-process WebDAV auto-sync worker so the
/// thread sleeps indefinitely (`0` wakeups/hour) when disabled or idle in `OnDemand` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSyncSignal {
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
    pub(super) last_sync_status: Arc<Mutex<Option<cbx_domain::WebDavSyncStatusRecord>>>,
    pub(super) ui_tx: Sender<UiEvent>,
    pub(super) ui_wakeup: UiWakeupSlot,
}

impl Clone for PeriodicWebDavSyncDeps {
    fn clone(&self) -> Self {
        Self {
            platform: Arc::clone(&self.platform),
            engine: self.engine.clone(),
            config: Arc::clone(&self.config),
            data_dir: self.data_dir.clone(),
            sync_credentials: self.sync_credentials.clone(),
            sync_in_flight_depth: Arc::clone(&self.sync_in_flight_depth),
            last_sync_status: Arc::clone(&self.last_sync_status),
            ui_tx: self.ui_tx.clone(),
            ui_wakeup: Arc::clone(&self.ui_wakeup),
        }
    }
}

const AUTO_SYNC_WORKER_NAME: &str = "clipboardx-auto-sync";

/// Self-healing supervisor handle for the single-process WebDAV background auto-sync worker.
///
/// Backed by [`SelfHealingActor`] so transient `EAGAIN` spawn failures surface error status
/// immediately and recover in-process on either idle heartbeats or subsequent sync signals.
#[derive(Clone, Default)]
pub(super) struct AutoSyncWorkerHandle {
    actor: SelfHealingActor<AutoSyncSignal, PeriodicWebDavSyncDeps>,
}

impl AutoSyncWorkerHandle {
    pub(super) fn new_unattached() -> Self {
        Self {
            actor: SelfHealingActor::new_unattached(),
        }
    }

    pub(super) fn attach_and_start(&self, deps: PeriodicWebDavSyncDeps) {
        self.actor.attach_and_start(
            AUTO_SYNC_WORKER_NAME,
            deps,
            run_periodic_webdav_sync_loop,
            report_initial_auto_sync_spawn_error,
        );
    }

    #[cfg(test)]
    fn attach_and_start_with<F>(&self, deps: PeriodicWebDavSyncDeps, spawn_worker: F)
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        self.actor.attach_and_start_with(
            deps,
            run_periodic_webdav_sync_loop,
            spawn_worker,
            report_initial_auto_sync_spawn_error,
        );
    }

    pub(super) fn send(&self, signal: AutoSyncSignal) -> bool {
        self.actor.send(
            AUTO_SYNC_WORKER_NAME,
            signal,
            run_periodic_webdav_sync_loop,
            move |deps, err| report_signal_auto_sync_spawn_error(deps, signal, err),
        )
    }

    #[cfg(test)]
    fn send_with<F>(&self, signal: AutoSyncSignal, spawn_worker: F) -> bool
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> std::io::Result<()>,
    {
        self.actor.send_with(
            signal,
            run_periodic_webdav_sync_loop,
            spawn_worker,
            move |deps, err| report_signal_auto_sync_spawn_error(deps, signal, err),
        )
    }

    pub(super) fn needs_respawn(&self) -> bool {
        self.actor.needs_respawn()
    }

    /// Respawns the auto-sync worker during idle UI heartbeats if a previous spawn failed.
    pub(super) fn poll_health(&self) -> bool {
        self.actor
            .poll_health(AUTO_SYNC_WORKER_NAME, run_periodic_webdav_sync_loop)
    }
}

fn report_initial_auto_sync_spawn_error(deps: &PeriodicWebDavSyncDeps, err: &std::io::Error) {
    tracing::warn!(error = %err, "failed to spawn background WebDAV auto-sync worker thread");
    let cfg = deps.config.load();
    if cfg.local.webdav_sync_enabled && !cfg.local.webdav_endpoint_url.trim().is_empty() {
        record_auto_sync_worker_unavailable(
            &deps.data_dir,
            &deps.last_sync_status,
            &deps.ui_tx,
            &deps.ui_wakeup,
            cbx_domain::WebDavSyncTrigger::AutoPeriodic,
            &format!("failed to start auto-sync worker: {err}"),
        );
    }
}

fn report_signal_auto_sync_spawn_error(
    deps: &PeriodicWebDavSyncDeps,
    signal: AutoSyncSignal,
    err: &std::io::Error,
) {
    tracing::warn!(
        error = %err,
        ?signal,
        "failed to respawn background WebDAV auto-sync worker thread"
    );
    let cfg = deps.config.load();
    let should_surface = cfg.local.webdav_sync_enabled
        && !cfg.local.webdav_endpoint_url.trim().is_empty()
        && match signal {
            AutoSyncSignal::SummonPull => cfg.local.webdav_pull_on_summon,
            AutoSyncSignal::ConfigChanged
            | AutoSyncSignal::LocalMutation
            | AutoSyncSignal::ManualSyncCompleted { .. } => true,
        };
    if should_surface {
        let trigger = match signal {
            AutoSyncSignal::SummonPull => cbx_domain::WebDavSyncTrigger::PanelSummon,
            AutoSyncSignal::LocalMutation => cbx_domain::WebDavSyncTrigger::AutoMutation,
            AutoSyncSignal::ConfigChanged | AutoSyncSignal::ManualSyncCompleted { .. } => {
                cbx_domain::WebDavSyncTrigger::AutoPeriodic
            }
        };
        record_auto_sync_worker_unavailable(
            &deps.data_dir,
            &deps.last_sync_status,
            &deps.ui_tx,
            &deps.ui_wakeup,
            trigger,
            &format!("background auto-sync worker unavailable: {err}"),
        );
    }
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
    last_sync_status: &Arc<Mutex<Option<cbx_domain::WebDavSyncStatusRecord>>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    trigger: cbx_domain::WebDavSyncTrigger,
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
fn run_periodic_webdav_sync_loop(deps: PeriodicWebDavSyncDeps, wake_rx: Receiver<AutoSyncSignal>) {
    let PeriodicWebDavSyncDeps {
        platform,
        engine,
        config,
        data_dir,
        sync_credentials,
        sync_in_flight_depth,
        last_sync_status,
        ui_tx,
        ui_wakeup,
    } = deps;
    let init_cfg = config.load();
    let mut scheduler = cbx_domain::AutoWebDavSyncScheduler::new(
        Instant::now(),
        init_cfg.local.webdav_sync_cadence,
    );
    let mut was_enabled = init_cfg.local.webdav_sync_enabled;
    let mut last_cadence = init_cfg.local.webdav_sync_cadence;
    let mut last_seen_revision = engine.snapshot_handle().load().revision;
    let mut creds_loaded = false;
    let mut cached_creds: Option<cbx_storage::StoredSyncCredentialsWithCache> = None;

    loop {
        let first_sig = match wait_for_auto_sync_wakeup(&scheduler, &config, &wake_rx) {
            AutoSyncWakeup::Signal(sig) => Some(sig),
            AutoSyncWakeup::Idle => None,
            AutoSyncWakeup::Closed => break,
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
            // Manual sync is active: park briefly instead of hot-spinning one core. The next
            // loop turn still drains any queued ManualSyncCompleted signal and reschedules.
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }

        if !load_auto_sync_credentials(
            &sync_credentials,
            &mut scheduler,
            &mut cached_creds,
            &mut creds_loaded,
            &data_dir,
            &last_sync_status,
            &ui_tx,
            &ui_wakeup,
            cadence,
        ) {
            continue;
        }

        let (succeeded, rate_limit_secs) = execute_auto_sync_attempt(
            &platform,
            &engine,
            &data_dir,
            &sync_credentials,
            &sync_in_flight_depth,
            &last_sync_status,
            &ui_tx,
            &ui_wakeup,
            &mut scheduler,
            &mut cached_creds,
            &cfg,
            endpoint.to_string(),
            &mut last_seen_revision,
        );
        scheduler.mark_finished_with_backoff(Instant::now(), succeeded, rate_limit_secs, cadence);
    }
}

/// Outcome of waiting for the next wakeup signal (or the scheduler timer expiry).
enum AutoSyncWakeup {
    Signal(AutoSyncSignal),
    Idle,
    Closed,
}

/// Blocks until the scheduler timer expires or a wakeup signal arrives, then reports what woke
/// the loop; `Closed` means the wakeup channel disconnected and the worker should exit.
fn wait_for_auto_sync_wakeup(
    scheduler: &cbx_domain::AutoWebDavSyncScheduler,
    config: &Arc<ArcSwap<AppConfig>>,
    wake_rx: &Receiver<AutoSyncSignal>,
) -> AutoSyncWakeup {
    let now_before_wait = Instant::now();
    let cfg_wait = config.load();
    let wait_due = scheduler.next_due_in(
        now_before_wait,
        cfg_wait.local.webdav_sync_enabled,
        !cfg_wait.local.webdav_endpoint_url.trim().is_empty(),
    );

    match wait_due {
        None => match wake_rx.recv() {
            Ok(sig) => AutoSyncWakeup::Signal(sig),
            Err(_) => AutoSyncWakeup::Closed,
        },
        Some(dur) if dur.is_zero() => wake_rx
            .try_recv()
            .map(AutoSyncWakeup::Signal)
            .unwrap_or(AutoSyncWakeup::Idle),
        Some(dur) => match wake_rx.recv_timeout(dur) {
            Ok(sig) => AutoSyncWakeup::Signal(sig),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => AutoSyncWakeup::Idle,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => AutoSyncWakeup::Closed,
        },
    }
}

/// Ensures the WebDAV auto-sync worker has usable credentials cached in memory. Returns `false`
/// when no credentials are available (the caller should `continue`); the failure status has
/// already been recorded and the scheduler backed off before returning `false`.
#[expect(
    clippy::too_many_arguments,
    reason = "stages the periodic auto-sync loop state and dependencies into named phases"
)]
fn load_auto_sync_credentials(
    sync_credentials: &SyncCredentialsStore,
    scheduler: &mut cbx_domain::AutoWebDavSyncScheduler,
    cached_creds: &mut Option<cbx_storage::StoredSyncCredentialsWithCache>,
    creds_loaded: &mut bool,
    data_dir: &Path,
    last_sync_status: &Arc<Mutex<Option<cbx_domain::WebDavSyncStatusRecord>>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    cadence: cbx_domain::WebDavSyncCadence,
) -> bool {
    if !*creds_loaded {
        match sync_credentials.load_with_cache() {
            Ok(Some((pw, pass, key))) if !pass.is_empty() => {
                *cached_creds = Some((pw, pass, key));
                *creds_loaded = true;
            }
            Ok(_) => {
                *cached_creds = None;
                *creds_loaded = false;
                let (trigger_kind, _) = scheduler.mark_started_plan();
                let sync_trigger = map_auto_sync_trigger(trigger_kind);
                let err = cbx_sync::SyncError::InvalidConfig(
                    cbx_config::t!("sync.missing_e2ee_pass_err").into_owned(),
                );
                record_auto_sync_failure(
                    data_dir,
                    last_sync_status,
                    ui_tx,
                    ui_wakeup,
                    sync_trigger,
                    &err,
                );
                scheduler.mark_finished_with_backoff(Instant::now(), false, None, cadence);
                return false;
            }
            Err(load_err) => {
                *cached_creds = None;
                *creds_loaded = false;
                let (trigger_kind, _) = scheduler.mark_started_plan();
                let sync_trigger = map_auto_sync_trigger(trigger_kind);
                tracing::warn!(
                    error = %load_err,
                    "background WebDAV auto-sync failed to load credentials"
                );
                let err = cbx_sync::SyncError::InvalidConfig(format!(
                    "failed to load sync credentials: {load_err}"
                ));
                record_auto_sync_failure(
                    data_dir,
                    last_sync_status,
                    ui_tx,
                    ui_wakeup,
                    sync_trigger,
                    &err,
                );
                scheduler.mark_finished_with_backoff(Instant::now(), false, None, cadence);
                return false;
            }
        }
    }

    if cached_creds.is_some() {
        return true;
    }
    // Defensive fallback: `creds_loaded` is true only when a snapshot was cached above.
    let (trigger_kind, _) = scheduler.mark_started_plan();
    let sync_trigger = map_auto_sync_trigger(trigger_kind);
    let err = cbx_sync::SyncError::InvalidConfig(
        cbx_config::t!("sync.missing_e2ee_pass_err").into_owned(),
    );
    record_auto_sync_failure(
        data_dir,
        last_sync_status,
        ui_tx,
        ui_wakeup,
        sync_trigger,
        &err,
    );
    scheduler.mark_finished_with_backoff(Instant::now(), false, None, cadence);
    false
}

/// Executes one automatic WebDAV synchronization attempt under the in-flight busy guard: plans
/// the trigger/direction, runs the engine sync, persists the outcome, updates the last status and
/// notifies the UI, then trims allocator caches. Returns `(succeeded, rate_limit_secs)` for the
/// caller's backoff scheduling.
#[expect(
    clippy::too_many_arguments,
    reason = "stages the periodic auto-sync loop state and dependencies into named phases"
)]
fn execute_auto_sync_attempt(
    platform: &PlatformBundle,
    engine: &CoreEngineActor,
    data_dir: &Path,
    sync_credentials: &SyncCredentialsStore,
    sync_in_flight_depth: &Arc<AtomicUsize>,
    last_sync_status: &Arc<Mutex<Option<cbx_domain::WebDavSyncStatusRecord>>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    scheduler: &mut cbx_domain::AutoWebDavSyncScheduler,
    cached_creds: &mut Option<cbx_storage::StoredSyncCredentialsWithCache>,
    cfg: &AppConfig,
    endpoint: String,
    last_seen_revision: &mut u64,
) -> (bool, Option<u64>) {
    let Some((webdav_password, e2ee_passphrase, seeded_key)) = cached_creds.clone() else {
        return (false, None);
    };
    let _busy_guard = ModalDialogGuard::acquire(Arc::clone(sync_in_flight_depth));
    let (trigger_kind, dir_token) = scheduler.mark_started_plan();
    let sync_trigger = map_auto_sync_trigger(trigger_kind);
    let direction = match dir_token {
        cbx_domain::AutoSyncDirectionToken::PushOnly => cbx_domain::SyncDirection::PushOnly,
        cbx_domain::AutoSyncDirectionToken::PullOnly => cbx_domain::SyncDirection::PullOnly,
        cbx_domain::AutoSyncDirectionToken::Bidirectional => {
            cbx_domain::SyncDirection::Bidirectional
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
            password: webdav_password,
            remote_dir,
            e2ee_passphrase,
            direction,
            data_dir,
            seeded_derived_key: seeded_key,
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
                data_dir,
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
                *last_seen_revision = engine.snapshot_handle().load().revision;
                let _ = ui_tx.send(UiEvent::HistoryUpdated);
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(ui_wakeup);
            } else if report.pushed_events > 0 || !report.is_complete() || prev_had_error {
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(ui_wakeup);
            }
            (true, None)
        }
        Err(err) => {
            tracing::debug!(error = %err, "background WebDAV auto-sync attempt skipped");
            let prev = last_sync_status.lock().ok().and_then(|g| g.clone());
            let outcome = cbx_sync::persist_webdav_sync_outcome(
                data_dir,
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
            trigger_ui_wakeup(ui_wakeup);
            (false, rl_secs)
        }
    };
    drop(_busy_guard);
    platform.system.trim_allocator_caches();
    (succeeded, rate_limit_secs)
}

const fn map_auto_sync_trigger(
    kind: cbx_domain::AutoSyncTriggerKind,
) -> cbx_domain::WebDavSyncTrigger {
    match kind {
        cbx_domain::AutoSyncTriggerKind::Periodic => cbx_domain::WebDavSyncTrigger::AutoPeriodic,
        cbx_domain::AutoSyncTriggerKind::Mutation => cbx_domain::WebDavSyncTrigger::AutoMutation,
        cbx_domain::AutoSyncTriggerKind::PanelSummon => cbx_domain::WebDavSyncTrigger::PanelSummon,
    }
}

fn record_auto_sync_failure(
    data_dir: &std::path::Path,
    last_sync_status: &Arc<Mutex<Option<cbx_domain::WebDavSyncStatusRecord>>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
    trigger: cbx_domain::WebDavSyncTrigger,
    err: &cbx_sync::SyncError,
) {
    let prev = last_sync_status.lock().ok().and_then(|g| g.clone());
    let outcome = cbx_sync::persist_webdav_sync_outcome(
        data_dir,
        prev.as_ref(),
        current_unix_ms(),
        trigger,
        Err(err),
    );
    if let Some(ref persist_err) = outcome.persist_error {
        tracing::warn!(error = %persist_err, "failed to persist auto-sync error status");
    }
    if let Ok(mut slot) = last_sync_status.lock() {
        *slot = Some(outcome.record);
    }
    let _ = ui_tx.send(UiEvent::UpdateStateChanged);
    trigger_ui_wakeup(ui_wakeup);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::AppRuntime;
    use crate::test_support::{IsolatedTestDir, acquire_headless_ui_test_lock};

    #[test]
    fn counterexample_auto_sync_handle_surfaces_spawn_error_and_self_heals_on_later_signal() {
        let _guard = acquire_headless_ui_test_lock();
        let dir = IsolatedTestDir::new("auto_sync_self_heal");
        let Ok(rt) = AppRuntime::new_for_headless_ui_test(dir.path()) else {
            return;
        };
        rt.update_config(|c| {
            c.local.webdav_sync_enabled = true;
            c.local.webdav_pull_on_summon = true;
            c.local.webdav_endpoint_url = "https://dav.example.com/remote".to_owned();
        });
        let (ui_tx, ui_rx) = std::sync::mpsc::channel();
        let deps = PeriodicWebDavSyncDeps {
            platform: Arc::clone(&rt.platform),
            engine: rt.engine.clone(),
            config: Arc::clone(&rt.config),
            data_dir: rt.paths.data_dir.clone(),
            sync_credentials: rt.sync_credentials.clone(),
            sync_in_flight_depth: Arc::clone(&rt.sync_in_flight_depth),
            last_sync_status: Arc::clone(&rt.last_webdav_sync_status),
            ui_tx,
            ui_wakeup: Arc::clone(&rt.ui.ui_wakeup),
        };

        let handle = AutoSyncWorkerHandle::new_unattached();
        // 1. Initial spawn fails (EAGAIN) -> error status is surfaced immediately.
        handle.attach_and_start_with(deps, |_task| {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "EAGAIN",
            ))
        });
        let snap1 = rt.webdav_sync_ui_snapshot();
        assert!(
            snap1
                .last_status
                .as_ref()
                .and_then(|s| s.last_error.as_deref())
                .is_some_and(|msg| msg.contains("EAGAIN")),
            "initial spawn failure must surface error status, got: {snap1:?}"
        );
        assert!(matches!(ui_rx.try_recv(), Ok(UiEvent::UpdateStateChanged)));

        // 2. Next SummonPull while EAGAIN persists still surfaces unavailable status.
        assert!(!handle.send_with(AutoSyncSignal::SummonPull, |_task| {
            Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "EAGAIN",
            ))
        }));
        let snap2 = rt.webdav_sync_ui_snapshot();
        assert!(
            snap2
                .last_status
                .as_ref()
                .and_then(|s| s.last_error.as_deref())
                .is_some_and(|msg| msg.contains("auto-sync worker unavailable")),
            "failed respawn on summon must keep surfacing error status, got: {snap2:?}"
        );

        // 3. Once thread spawning recovers, SummonPull respawns the real worker in-process
        //    and surfaces missing-credentials error instead of staying dead or stale-synced.
        assert!(handle.send(AutoSyncSignal::SummonPull));
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        let mut saw_missing_creds = false;
        while Instant::now() < deadline {
            let snap = rt.webdav_sync_ui_snapshot();
            if snap
                .last_status
                .as_ref()
                .and_then(|s| s.last_error.as_deref())
                .is_some_and(|msg| !msg.contains("auto-sync worker unavailable"))
            {
                saw_missing_creds = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            saw_missing_creds,
            "self-healed worker must process SummonPull and report missing credentials rather than stale status"
        );

        rt.shutdown_gracefully();
        rt.engine.shutdown();
    }
}
