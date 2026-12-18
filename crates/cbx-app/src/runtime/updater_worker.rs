//! On-demand background workers for manual zero-telemetry software update checks,
//! release archive verification, and RapidOCR plugin downloads.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use arc_swap::ArcSwap;
use cbx_engine::CoreEngineActor;
use cbx_model::{AppConfig, SingleInstanceWakeup, UpdateChannel, UpdateClient, UpdateReleaseInfo};
use cbx_ocr::{InstalledOcrPlugin, OcrPluginManager, OcrRuntimeRegistry};
use cbx_platform::{
    PlatformBundle, clear_stale_single_instance_wakeup, poll_single_instance_wakeup,
};
use cbx_updater::{GitHubUpdateClient, current_platform_key, download_and_verify_release};
use serde::{Deserialize, Serialize};

use super::background_workers::{LazyOcrWorker, prune_transient_disk_caches};
use super::confidential_scrubber::ConfidentialClipboardScrubber;
use super::config_persister::ConfigPersister;
use super::storage_worker::SyncCredentialsStore;
use super::{
    ModalDialogGuard, OcrDownloadStatus, UiEvent, UiWakeupSlot, UpdateStatus, trigger_ui_wakeup,
};
use crate::daemon::worker_bridge::WorkerIpcClient;

const PENDING_UPDATE_CACHE_FILE: &str = "pending_update.json";
const PENDING_UPDATE_MAX_AGE_SECS: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedPendingUpdate {
    checked_at_epoch_secs: u64,
    info: UpdateReleaseInfo,
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Persists or clears the one-shot headless update check cache under `data_dir`.
pub(crate) fn save_or_clear_pending_update(data_dir: &Path, info: Option<&UpdateReleaseInfo>) {
    let path = data_dir.join(PENDING_UPDATE_CACHE_FILE);
    let Some(release) = info else {
        let _ = std::fs::remove_file(&path);
        return;
    };
    let payload = CachedPendingUpdate {
        checked_at_epoch_secs: current_epoch_secs(),
        info: release.clone(),
    };
    if let Ok(raw) = serde_json::to_vec(&payload) {
        let tmp = data_dir.join(format!("{PENDING_UPDATE_CACHE_FILE}.tmp"));
        if std::fs::write(&tmp, raw).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
}

/// Loads a fresh (<24h) unignored update discovered by a headless background check, if any.
pub(crate) fn load_fresh_pending_update(
    data_dir: &Path,
    current_version: &str,
    ignored_version: Option<&str>,
) -> Option<UpdateReleaseInfo> {
    let path = data_dir.join(PENDING_UPDATE_CACHE_FILE);
    let bytes = std::fs::read(&path).ok()?;
    let cached: CachedPendingUpdate = serde_json::from_slice(&bytes).ok()?;
    let now = current_epoch_secs();
    if now.saturating_sub(cached.checked_at_epoch_secs) > PENDING_UPDATE_MAX_AGE_SECS {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let clean_found = cached.info.version.trim().trim_start_matches(['v', 'V']);
    let clean_current = current_version.trim().trim_start_matches(['v', 'V']);
    if clean_found.eq_ignore_ascii_case(clean_current) {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    if ignored_version.is_some_and(|ign| {
        ign.trim()
            .trim_start_matches(['v', 'V'])
            .eq_ignore_ascii_case(clean_found)
    }) {
        return None;
    }
    Some(cached.info)
}

const UPDATE_CHECK_STARTUP_DELAY: Duration = Duration::from_secs(15);
const UPDATE_CHECK_RETRY_DELAY: Duration = Duration::from_secs(180);
const UPDATE_CHECK_PERIODIC_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

fn next_periodic_update_delay(is_first_attempt: bool, failed: bool) -> Duration {
    if is_first_attempt && failed {
        UPDATE_CHECK_RETRY_DELAY
    } else {
        UPDATE_CHECK_PERIODIC_INTERVAL
    }
}

pub(super) fn spawn_periodic_update_check(
    platform: Arc<PlatformBundle>,
    config: Arc<ArcSwap<AppConfig>>,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-periodic-update".to_owned())
        .spawn(move || {
            let mut next_sleep = UPDATE_CHECK_STARTUP_DELAY;
            let mut is_first_attempt = true;

            loop {
                thread::sleep(next_sleep);

                let cfg = config.load();
                let (enabled, channel, ignored_version) = (
                    cfg.local.background_auto_update,
                    cfg.local.update_channel,
                    cfg.local.ignored_update_version.clone(),
                );

                let already_actionable = status_arc.lock().is_ok_and(|s| {
                    matches!(
                        *s,
                        UpdateStatus::Checking
                            | UpdateStatus::Available(_)
                            | UpdateStatus::Downloading(_)
                            | UpdateStatus::ReadyToRestart { .. }
                    )
                });

                if !enabled || already_actionable {
                    is_first_attempt = false;
                    next_sleep = UPDATE_CHECK_PERIODIC_INTERVAL;
                    continue;
                }

                let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
                let failed = match client.check_latest(channel) {
                    Ok(Some(info)) => {
                        let clean_found = info.version.trim().trim_start_matches(['v', 'V']);
                        let is_ignored = ignored_version.as_deref().is_some_and(|ign| {
                            ign.trim()
                                .trim_start_matches(['v', 'V'])
                                .eq_ignore_ascii_case(clean_found)
                        });
                        if !is_ignored {
                            if let Ok(mut s) = status_arc.lock() {
                                *s = UpdateStatus::Available(info);
                            }
                            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                            trigger_ui_wakeup(&ui_wakeup);
                        }
                        false
                    }
                    Ok(None) => false,
                    Err(err) => {
                        tracing::debug!(error = %err, "background update check skipped");
                        true
                    }
                };

                platform.system.trim_allocator_caches();
                next_sleep = next_periodic_update_delay(is_first_attempt, failed);
                is_first_attempt = false;
            }
        })
        .ok();
}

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

/// Runs event-driven, zero-idle-poll E2EE WebDAV background synchronization in single-process
/// desktop mode whenever `webdav_sync_enabled` is enabled.
///
/// Sleeps on `wake_rx.recv()` (`0` wakeups/hour) when sync is disabled, unconfigured, or set to
/// `OnDemand` with no queued summon pull, caches loaded credentials in `Zeroizing` memory until
/// `ConfigChanged`, and avoids waking hidden UI windows on silent no-op sync cycles.
pub(super) fn spawn_periodic_webdav_sync(deps: PeriodicWebDavSyncDeps) {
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
    thread::Builder::new()
        .name("clipboardx-auto-sync".to_owned())
        .spawn(move || {
            let init_cfg = config.load();
            let mut scheduler = crate::daemon::state::AutoWebDavSyncScheduler::new(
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
                    crate::daemon::state::AutoSyncTriggerKind::Periodic => {
                        cbx_sync::WebDavSyncTrigger::AutoPeriodic
                    }
                    crate::daemon::state::AutoSyncTriggerKind::Mutation => {
                        cbx_sync::WebDavSyncTrigger::AutoMutation
                    }
                    crate::daemon::state::AutoSyncTriggerKind::PanelSummon => {
                        cbx_sync::WebDavSyncTrigger::PanelSummon
                    }
                };
                let direction = match dir_token {
                    crate::daemon::state::AutoSyncDirectionToken::PushOnly => {
                        cbx_sync::SyncDirection::PushOnly
                    }
                    crate::daemon::state::AutoSyncDirectionToken::PullOnly => {
                        cbx_sync::SyncDirection::PullOnly
                    }
                    crate::daemon::state::AutoSyncDirectionToken::Bidirectional => {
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
                        let rec = cbx_sync::WebDavSyncStatusRecord::from_success(
                            attempt_ms,
                            sync_trigger,
                            report,
                        );
                        let _ = cbx_sync::save_webdav_sync_status(&data_dir, &rec);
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
                        let rl_secs = match &err {
                            cbx_sync::SyncError::RateLimited {
                                retry_after_secs, ..
                            } => Some(*retry_after_secs),
                            _ => None,
                        };
                        tracing::debug!(error = %err, "background WebDAV auto-sync attempt skipped");
                        let prev = last_sync_status
                            .lock()
                            .ok()
                            .and_then(|g| g.clone())
                            .or_else(|| cbx_sync::load_webdav_sync_status(&data_dir));
                        let rec = cbx_sync::WebDavSyncStatusRecord::from_failure_with_rate_limit(
                            prev.as_ref(),
                            attempt_ms,
                            sync_trigger,
                            &err.to_string(),
                            rl_secs,
                        );
                        let _ = cbx_sync::save_webdav_sync_status(&data_dir, &rec);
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
        })
        .ok();
}

pub(super) struct BackgroundMaintenanceDeps {
    pub(super) platform: Arc<PlatformBundle>,
    pub(super) engine: CoreEngineActor,
    pub(super) config: Arc<ArcSwap<AppConfig>>,
    pub(super) confidential_scrubber: ConfidentialClipboardScrubber,
    pub(super) data_dir: PathBuf,
    pub(super) has_native_wakeup_listener: bool,
    pub(super) writes_since_prune: Arc<AtomicUsize>,
    pub(super) ui_tx: Sender<UiEvent>,
    pub(super) ui_wakeup: UiWakeupSlot,
}

pub(super) fn spawn_background_maintenance(deps: BackgroundMaintenanceDeps) {
    let BackgroundMaintenanceDeps {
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
    thread::Builder::new()
        .name("clipboardx-maintenance".to_owned())
        .spawn(move || {
            let mut ticks: u64 = 0;
            let mut retention_tracker =
                crate::daemon::state::RetentionPruneTracker::new(Instant::now());
            loop {
                thread::sleep(Duration::from_millis(280));
                ticks = ticks.wrapping_add(1);
                let _ = confidential_scrubber.poll_and_scrub_due(&platform);
                if crate::daemon::state::should_poll_wakeup_signal_file(has_native_wakeup_listener)
                    && let Some(signal) = poll_single_instance_wakeup(&data_dir)
                {
                    let ev = match signal {
                        SingleInstanceWakeup::Toggle => UiEvent::TogglePanelFromCli,
                        SingleInstanceWakeup::Wake => UiEvent::ActivateExistingInstance,
                    };
                    let _ = ui_tx.send(ev);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                if ticks.is_multiple_of(7)
                    && engine.snapshot_handle().load().vault_unlocked
                    && let Ok(true) = engine.expire_vault_if_timed_out()
                {
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                if ticks.is_multiple_of(18) {
                    let otp_ttl = config.load().portable.auto_expire_otp_seconds;
                    if otp_ttl > 0
                        && let Ok(burned) = engine.purge_expired_otp()
                        && burned > 0
                    {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                }
                let newly_written = writes_since_prune.swap(0, Ordering::AcqRel);
                if newly_written > 0 {
                    retention_tracker.record_writes(newly_written);
                }
                let now = Instant::now();
                let max_items_enabled = config.load().portable.retention.max_items > 0;
                if let Some(reason) = retention_tracker.due_reason(now, max_items_enabled) {
                    let pruned = engine.prune_retention().unwrap_or(0);
                    retention_tracker.mark_completed(now, reason);
                    if pruned > 0 {
                        let _ = ui_tx.send(UiEvent::HistoryUpdated);
                        trigger_ui_wakeup(&ui_wakeup);
                    }
                    if reason == crate::daemon::state::RetentionPruneReason::PeriodicMaintenance {
                        let _ = prune_transient_disk_caches(&data_dir, &data_dir.join("updates"));
                        engine.checkpoint_wal_passive();
                        platform.system.trim_allocator_caches();
                    }
                }
            }
        })
        .ok();
}

pub(super) struct RapidOcrDownloadDeps {
    pub(super) manager: OcrPluginManager,
    pub(super) ocr_registry: Arc<OcrRuntimeRegistry>,
    pub(super) ocr_worker: LazyOcrWorker,
    pub(super) status_arc: Arc<Mutex<OcrDownloadStatus>>,
    pub(super) config_arc: Arc<ArcSwap<AppConfig>>,
    pub(super) config_write_lock: Arc<Mutex<()>>,
    pub(super) engine: CoreEngineActor,
    pub(super) config_persister: ConfigPersister,
    pub(super) worker_ipc: Option<Arc<WorkerIpcClient>>,
    pub(super) ui_tx: Sender<UiEvent>,
    pub(super) ui_wakeup: UiWakeupSlot,
}

pub(super) fn spawn_rapidocr_download(deps: RapidOcrDownloadDeps) {
    let RapidOcrDownloadDeps {
        manager,
        ocr_registry,
        ocr_worker,
        status_arc,
        config_arc,
        config_write_lock,
        engine,
        config_persister,
        worker_ipc,
        ui_tx,
        ui_wakeup,
    } = deps;
    thread::Builder::new()
        .name("clipboardx-rapidocr-download".to_owned())
        .spawn(move || {
            ocr_registry.invalidate();
            ocr_worker.release_warm_worker();
            let result =
                download_rapidocr_manifest_and_install(&manager, &status_arc, &ui_tx, &ui_wakeup);
            match result {
                Ok(installed) => {
                    let plugin_id = installed.manifest.id;
                    let updated = {
                        let _guard = config_write_lock.lock();
                        let mut next = (**config_arc.load()).clone();
                        next.local.active_ocr_plugin = Some(plugin_id.clone());
                        config_arc.store(Arc::new(next.clone()));
                        next
                    };
                    let _ = engine.update_config(updated);
                    ocr_registry.refresh(Some(&plugin_id));
                    config_persister.schedule_save(None);
                    if let Some(ipc) = worker_ipc.as_ref() {
                        config_persister.flush_now();
                        ipc.reload_config();
                    }
                    if let Ok(mut s) = status_arc.lock() {
                        *s = OcrDownloadStatus::Idle;
                    }
                    let _ = ui_tx.send(UiEvent::ConfigUpdated);
                    trigger_ui_wakeup(&ui_wakeup);
                }
                Err(err) => {
                    let current_plugin = config_arc.load().local.active_ocr_plugin.clone();
                    ocr_registry.refresh(current_plugin.as_deref());
                    if let Ok(mut s) = status_arc.lock() {
                        *s = OcrDownloadStatus::Error(err);
                    }
                    let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                    trigger_ui_wakeup(&ui_wakeup);
                }
            }
        })
        .ok();
}

pub(super) fn spawn_manual_update_check(
    channel: UpdateChannel,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-update-check".to_owned())
        .spawn(move || {
            let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
            let next = match client.check_latest(channel) {
                Ok(Some(info)) => UpdateStatus::Available(info),
                Ok(None) => UpdateStatus::UpToDate,
                Err(err) => UpdateStatus::Error(err.to_string()),
            };
            if let Ok(mut s) = status_arc.lock() {
                *s = next;
            }
            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
            trigger_ui_wakeup(&ui_wakeup);
        })
        .ok();
}

pub(super) fn spawn_update_download(
    info: UpdateReleaseInfo,
    staging_dir: PathBuf,
    status_arc: Arc<Mutex<UpdateStatus>>,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    thread::Builder::new()
        .name("clipboardx-update-download".to_owned())
        .spawn(move || {
            let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
            let staged = std::env::current_exe()
                .map_err(|err| cbx_model::UpdaterError::Install(err.to_string()))
                .and_then(|current_exe| {
                    download_and_verify_release(
                        &info,
                        &staging_dir,
                        client.public_key_hex(),
                        current_platform_key(),
                        &current_exe,
                    )
                });
            let next = match staged {
                Ok(staged) => UpdateStatus::ReadyToRestart { info, staged },
                Err(err) => UpdateStatus::Error(err.to_string()),
            };
            if let Ok(mut s) = status_arc.lock() {
                *s = next;
            }
            let _ = ui_tx.send(UiEvent::UpdateStateChanged);
            trigger_ui_wakeup(&ui_wakeup);
        })
        .ok();
}

fn download_rapidocr_manifest_and_install(
    manager: &OcrPluginManager,
    status_arc: &Arc<Mutex<OcrDownloadStatus>>,
    ui_tx: &Sender<UiEvent>,
    ui_wakeup: &UiWakeupSlot,
) -> Result<InstalledOcrPlugin, String> {
    let mut last_emit = std::time::Instant::now()
        .checked_sub(Duration::from_millis(200))
        .unwrap_or_else(std::time::Instant::now);
    let mut last_stage = "";

    manager
        .install_official_rapidocr_with_progress(|downloaded, total, stage| {
            let now = std::time::Instant::now();
            if stage != last_stage || now.duration_since(last_emit) >= Duration::from_millis(80) {
                last_stage = stage;
                last_emit = now;
                if let Ok(mut s) = status_arc.lock() {
                    *s = OcrDownloadStatus::Downloading {
                        stage: stage.to_owned(),
                        downloaded_bytes: downloaded,
                        total_bytes: total,
                    };
                }
                let _ = ui_tx.send(UiEvent::UpdateStateChanged);
                trigger_ui_wakeup(ui_wakeup);
            }
        })
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn periodic_update_check_delay_policy_retries_startup_failure_then_runs_every_six_hours() {
        assert_eq!(UPDATE_CHECK_STARTUP_DELAY, Duration::from_secs(15));
        assert_eq!(
            next_periodic_update_delay(true, true),
            Duration::from_secs(180)
        );
        assert_eq!(
            next_periodic_update_delay(true, false),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, true),
            Duration::from_secs(6 * 60 * 60)
        );
        assert_eq!(
            next_periodic_update_delay(false, false),
            Duration::from_secs(6 * 60 * 60)
        );
    }

    #[test]
    fn update_status_helpers_reflect_actionable_release_states() {
        assert_eq!(UpdateStatus::Idle.release_info(), None);
        assert!(!UpdateStatus::Idle.has_actionable_update());
        assert!(!UpdateStatus::Checking.has_actionable_update());
        assert!(!UpdateStatus::UpToDate.has_actionable_update());
        assert!(!UpdateStatus::Error("net".into()).has_actionable_update());

        let sample = UpdateReleaseInfo {
            version: "0.8.0".into(),
            published_at: "2026-12-08".into(),
            release_url: "https://example.com/releases/v0.8.0".into(),
            notes: "notes".into(),
            download_url: "https://example.com/a.zip".into(),
            sha256_hex: "00".repeat(32),
            signature_hex: "11".repeat(64),
        };
        let avail = UpdateStatus::Available(sample);
        assert!(avail.has_actionable_update());
        assert_eq!(
            avail.release_info().map(|i| i.version.as_str()),
            Some("0.8.0")
        );
    }
}
