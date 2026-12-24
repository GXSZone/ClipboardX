//! Zero-GPU thin background daemon host keeping standby RAM in the 3-8 MiB range.
//!
//! Never initializes GPUI, wgpu, Vulkan, Mesa, EGL, or Fontconfig inside the resident process.
//! Owns the single-instance lock, sub-millisecond wakeup listener, clipboard capture & selection
//! ownership, KSNI D-Bus system tray, global hotkeys, confidential clipboard 30s scrubber,
//! serial auto-paste/autofill executor, and short-lived zeroizing vault DEK handoff cache,
//! spawning an ephemeral `--ui-worker` child process strictly while a window is needed.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cbx_config::{AppPaths, ConfigStore};
use cbx_domain::AutoWebDavSyncScheduler;
use cbx_domain::{
    AppConfig, ClipItemId, ClipboardXError, HotkeyEventKind, PlatformCapabilities, SettingsTab,
    SingleInstanceWakeup,
};
use cbx_engine::{CoreEngineActor, EngineWakeup};
use cbx_ocr::{ChildCommandConfigurator, OcrRuntimeRegistry};
use cbx_platform::{
    CaptureGate, ClipboardWatchSubscription, HotkeySubscription, PlatformBundle,
    SelfWriteSuppressor, TrayController, clear_stale_single_instance_wakeup,
};
use cbx_platform_shared::{ShutdownFlushHook, ShutdownHookGuard};
use cbx_shell_fsm::SequentialPasteQueue;
use cbx_updater::prune_stale_updates_dir;

use super::CHECK_UPDATE_ONCE_CLI_FLAG;
use super::capsule_host::NativeCapsuleHost;
use super::host_loop::DaemonLoopCtx;
use super::worker_process::{
    ActiveUiWorker, UiWorkerSpawnRequest, shutdown_worker_gracefully, spawn_ui_worker_process,
};
use cbx_ipc::ipc::{DaemonNotice, DaemonToWorkerMsg, WorkerToDaemonMsg};
use cbx_runtime::daemon::paste_worker::PasteExecutor;
use cbx_runtime::daemon::shared::ensure_runtime_dirs;
use cbx_runtime::daemon::shared::resolve_sibling_ui_binary;
use cbx_runtime::daemon::state::{
    DaemonUpdateCheckScheduler, DaemonVaultDekCache, RetentionPruneReason, RetentionPruneTracker,
    WorkerDispatchPlan, build_daemon_tray_labels, classify_worker_slot_state,
    decide_worker_dispatch, resolve_worker_env_overrides, run_daemon_sync_once_subprocess,
    terminate_all_retiring_workers,
};
use cbx_runtime::host::background_workers::{
    ClipboardWatcherDeps, LazyOcrWorker, OcrWorkerDeps, WorkerOwnedHotkeySubscription,
    prune_transient_disk_caches, start_background_clipboard_watcher,
};
use cbx_runtime::host::confidential_scrubber::ConfidentialClipboardScrubber;
use cbx_runtime::host::noop_history_updated_hook;
use cbx_runtime::host::storage_worker::{
    SyncCredentialsStore, spawn_isolated_engine_actor_with_cap,
};

pub(super) const OTP_PURGE_INTERVAL: Duration = Duration::from_secs(5);
pub(super) const VAULT_DEK_SWEEP_INTERVAL: Duration = Duration::from_secs(2);

pub(super) enum DaemonEvent {
    WakeupSignal(SingleInstanceWakeup),
    PollSubsystems,
    HistoryMutated,
    QueueClipCaptured(ClipItemId),
    HotkeyIssueReported(Option<String>),
    WorkerMessage {
        worker_id: u64,
        msg: WorkerToDaemonMsg,
    },
    WorkerExited {
        worker_id: u64,
    },
    UpdateCheckFinished {
        succeeded: bool,
    },
    AutoSyncFinished {
        succeeded: bool,
        pulled_events: usize,
        rate_limit_secs: Option<u64>,
    },
    ShutdownSignal,
}

pub(super) struct WorkerSpawnContext<'a> {
    pub(super) platform: &'a PlatformBundle,
    pub(super) cli_data_dir: Option<&'a Path>,
    pub(super) event_tx: &'a Sender<DaemonEvent>,
    pub(super) gpu_affinity_disabled: bool,
}

pub(super) fn sync_daemon_tray_labels(
    tray: &Option<Box<dyn TrayController>>,
    paused: bool,
    ignore_next_armed: bool,
) {
    if let Some(t) = tray.as_ref() {
        t.sync_labels(&build_daemon_tray_labels(paused, ignore_next_armed));
    }
}

pub(super) fn apply_daemon_paused(
    platform: &PlatformBundle,
    gate: &CaptureGate,
    paused: &AtomicBool,
    tray: &Option<Box<dyn TrayController>>,
    active_worker: Option<&mut ActiveUiWorker>,
    next: bool,
) {
    if next {
        gate.pause_indefinitely();
        paused.store(true, Ordering::Release);
    } else {
        platform.resume_capture(gate);
        paused.store(false, Ordering::Release);
    }
    sync_daemon_tray_labels(tray, next, gate.is_ignore_next_once_armed());
    if let Some(worker) = active_worker {
        let _ = worker.send(&DaemonToWorkerMsg::PausedChanged { paused: next });
    }
}

pub(super) fn send_daemon_event(
    platform: &PlatformBundle,
    tx: &Sender<DaemonEvent>,
    ev: DaemonEvent,
) {
    let _ = tx.send(ev);
    platform.desktop.wake_resident_daemon_event_pump();
}

pub(super) fn spawn_next_ui_worker(
    next_worker_id: &mut u64,
    spawn_ctx: &WorkerSpawnContext<'_>,
    initial_settings_tab: Option<SettingsTab>,
) -> Option<ActiveUiWorker> {
    let wid = *next_worker_id;
    *next_worker_id = next_worker_id.wrapping_add(1);
    let env_overrides =
        resolve_worker_env_overrides(spawn_ctx.platform, spawn_ctx.gpu_affinity_disabled);
    let msg_tx = spawn_ctx.event_tx.clone();
    let exit_tx = spawn_ctx.event_tx.clone();
    let spawned = spawn_ui_worker_process(
        UiWorkerSpawnRequest {
            worker_id: wid,
            data_dir_override: spawn_ctx.cli_data_dir,
            isolated_secret: false,
            initial_settings_tab,
            env_overrides: &env_overrides,
            desktop: Arc::clone(&spawn_ctx.platform.desktop),
        },
        move |worker_id, msg| {
            let _ = msg_tx.send(DaemonEvent::WorkerMessage { worker_id, msg });
        },
        move |worker_id| {
            let _ = exit_tx.send(DaemonEvent::WorkerExited { worker_id });
        },
    );
    spawn_ctx
        .platform
        .window_focus
        .set_companion_ui_pid(spawned.as_ref().map(|w| w.child.id()));
    spawned
}

pub(super) fn dispatch_or_spawn_worker(
    active_worker: &mut Option<ActiveUiWorker>,
    retiring_workers: &mut Vec<(Child, Instant)>,
    next_worker_id: &mut u64,
    spawn_ctx: &WorkerSpawnContext<'_>,
    msg: &DaemonToWorkerMsg,
    initial_settings_tab: Option<SettingsTab>,
) -> bool {
    let now = Instant::now();
    let slot_state = match active_worker.as_ref() {
        None => classify_worker_slot_state(false, false, false, Duration::ZERO),
        Some(w) => classify_worker_slot_state(
            true,
            w.exiting,
            w.ready,
            now.saturating_duration_since(w.spawned_at),
        ),
    };
    let is_panel_show_or_toggle = matches!(
        msg,
        DaemonToWorkerMsg::ShowPanel | DaemonToWorkerMsg::TogglePanel
    );
    match decide_worker_dispatch(slot_state, is_panel_show_or_toggle) {
        WorkerDispatchPlan::SuppressDuplicateWhileStarting => false,
        WorkerDispatchPlan::ForwardToActive => {
            if let Some(worker) = active_worker.as_mut() {
                if worker.send(msg) {
                    return is_panel_show_or_toggle;
                }
                if let Some(failed) = active_worker.take() {
                    retiring_workers.push((failed.child, Instant::now()));
                }
                spawn_ctx.platform.window_focus.set_companion_ui_pid(None);
                *active_worker =
                    spawn_next_ui_worker(next_worker_id, spawn_ctx, initial_settings_tab);
            }
            false
        }
        WorkerDispatchPlan::RetireStalledAndSpawnNew => {
            if let Some(stalled_worker) = active_worker.take() {
                tracing::warn!(
                    worker_id = stalled_worker.id,
                    "ephemeral UI worker stalled before Ready; retiring and respawning"
                );
                retiring_workers.push((stalled_worker.child, Instant::now()));
            }
            spawn_ctx.platform.window_focus.set_companion_ui_pid(None);
            *active_worker = spawn_next_ui_worker(next_worker_id, spawn_ctx, initial_settings_tab);
            false
        }
        WorkerDispatchPlan::RetireExitingAndSpawnNew => {
            if let Some(old_worker) = active_worker.take() {
                retiring_workers.push((old_worker.child, Instant::now()));
            }
            spawn_ctx.platform.window_focus.set_companion_ui_pid(None);
            *active_worker = spawn_next_ui_worker(next_worker_id, spawn_ctx, initial_settings_tab);
            false
        }
        WorkerDispatchPlan::SpawnNew => {
            *active_worker = spawn_next_ui_worker(next_worker_id, spawn_ctx, initial_settings_tab);
            false
        }
    }
}

pub(super) fn wire_tray_wakeup(
    tray: &Option<Box<dyn TrayController>>,
    platform: &Arc<PlatformBundle>,
    event_tx: &Sender<DaemonEvent>,
) -> bool {
    let Some(t) = tray.as_ref() else {
        return true;
    };
    let plat = Arc::clone(platform);
    let tx = event_tx.clone();
    t.set_wakeup_callback(Arc::new(move || {
        send_daemon_event(&plat, &tx, DaemonEvent::PollSubsystems);
    }))
}

pub(super) fn wire_hotkey_wakeup(
    hotkey_sub: &Option<Box<dyn HotkeySubscription>>,
    platform: &Arc<PlatformBundle>,
    event_tx: &Sender<DaemonEvent>,
) -> bool {
    let Some(sub) = hotkey_sub.as_ref() else {
        return true;
    };
    let plat = Arc::clone(platform);
    let tx = event_tx.clone();
    sub.set_wakeup_callback(Arc::new(move || {
        send_daemon_event(&plat, &tx, DaemonEvent::PollSubsystems);
    }))
}

pub(super) fn register_daemon_hotkeys(
    platform: &Arc<PlatformBundle>,
    cfg: &AppConfig,
    async_portal: bool,
    required_event: Option<HotkeyEventKind>,
    event_tx: &Sender<DaemonEvent>,
) -> Result<Box<dyn HotkeySubscription>, String> {
    let issue_tx = event_tx.clone();
    let issue_plat = Arc::clone(platform);
    let issue_cb = Arc::new(move |issue: cbx_platform::HotkeyRegistrationIssue| {
        let formatted = format!("{} ({})", issue.shortcut, issue.reason);
        tracing::warn!(
            slot = ?issue.slot,
            shortcut = %issue.shortcut,
            reason = %issue.reason,
            "daemon global hotkey registration reported issue"
        );
        send_daemon_event(
            &issue_plat,
            &issue_tx,
            DaemonEvent::HotkeyIssueReported(Some(formatted)),
        );
    });
    let slots = cbx_platform::GlobalHotkeySlots::from_config(cfg);
    if async_portal {
        let input = Arc::clone(&platform.input);
        let proxy = WorkerOwnedHotkeySubscription::spawn(
            move || input.register_global_hotkeys(&slots, required_event, issue_cb),
            || {},
        );
        Ok(Box::new(proxy))
    } else {
        match platform
            .input
            .register_global_hotkeys(&slots, required_event, issue_cb)
        {
            Ok(sub) => Ok(sub),
            Err(err) => {
                let msg = err.to_string();
                send_daemon_event(
                    platform,
                    event_tx,
                    DaemonEvent::HotkeyIssueReported(Some(msg.clone())),
                );
                Err(msg)
            }
        }
    }
}

/// Spawns the detached one-shot update check subprocess when no UI worker is resident and the
/// background update schedule is due.
pub(super) fn maybe_spawn_update_probe(
    active_worker_idle: bool,
    update_scheduler: &mut DaemonUpdateCheckScheduler,
    now: Instant,
    cfg: &AppConfig,
    cli_data_dir: Option<&Path>,
    event_tx: &Sender<DaemonEvent>,
    platform: &Arc<PlatformBundle>,
) {
    let bg_update_enabled = cfg.local.background_auto_update;
    if !active_worker_idle || !update_scheduler.should_trigger(now, bg_update_enabled) {
        return;
    }
    update_scheduler.mark_started();
    let data_dir_arg = cli_data_dir.map(Path::to_path_buf);
    let tx = event_tx.clone();
    let plat = Arc::clone(platform);
    if let Err(err) = thread::Builder::new()
        .name("clipboardx-daemon-update-probe".to_owned())
        .spawn(move || {
            let succeeded = std::env::current_exe().ok().is_some_and(|cur| {
                let ui_bin = resolve_sibling_ui_binary(&cur);
                let mut cmd = Command::new(ui_bin);
                cmd.arg(CHECK_UPDATE_ONCE_CLI_FLAG);
                if let Some(dir) = data_dir_arg.as_deref() {
                    cmd.arg("--data-dir").arg(dir);
                }
                cmd.stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                plat.system.configure_background_child_command(&mut cmd);
                cmd.status().is_ok_and(|s| s.success())
            });
            send_daemon_event(&plat, &tx, DaemonEvent::UpdateCheckFinished { succeeded });
        })
    {
        tracing::warn!(error = %err, "failed to spawn daemon update probe thread");
        update_scheduler.mark_finished(now, false);
    }
}

/// Spawns the detached one-shot WebDAV sync subprocess when the auto-sync schedule is due and no
/// sync subprocess is already in flight.
pub(super) fn maybe_spawn_auto_sync(
    auto_sync_scheduler: &mut AutoWebDavSyncScheduler,
    now: Instant,
    cfg: &AppConfig,
    cli_data_dir: Option<&Path>,
    event_tx: &Sender<DaemonEvent>,
    platform: &Arc<PlatformBundle>,
) {
    let auto_sync_enabled = cfg.local.webdav_sync_enabled;
    let auto_sync_endpoint_ok = !cfg.local.webdav_endpoint_url.trim().is_empty();
    if auto_sync_scheduler.is_in_flight()
        || !auto_sync_scheduler.should_trigger(now, auto_sync_enabled, auto_sync_endpoint_ok)
    {
        return;
    }
    let (trigger_kind, dir_kind) = auto_sync_scheduler.mark_started_plan();
    let trigger_token = trigger_kind.cli_token();
    let dir_token = dir_kind.cli_token();
    let data_dir_arg = cli_data_dir.map(Path::to_path_buf);
    let tx = event_tx.clone();
    let plat = Arc::clone(platform);
    if let Err(err) = thread::Builder::new()
        .name("clipboardx-daemon-auto-sync".to_owned())
        .spawn(move || {
            let (succeeded, pulled_events, rate_limit_secs) = run_daemon_sync_once_subprocess(
                &plat,
                data_dir_arg.as_deref(),
                trigger_token,
                dir_token,
            );
            send_daemon_event(
                &plat,
                &tx,
                DaemonEvent::AutoSyncFinished {
                    succeeded,
                    pulled_events,
                    rate_limit_secs,
                },
            );
        })
    {
        tracing::warn!(error = %err, "failed to spawn daemon auto-sync thread");
        auto_sync_scheduler.mark_finished_with_backoff(
            now,
            false,
            None,
            cfg.local.webdav_sync_cadence,
        );
    }
}

/// Runs the due retention prune on the engine and reports the outcome to the prune tracker.
pub(super) fn maybe_prune_retention(
    engine: &CoreEngineActor,
    active_worker: &mut Option<ActiveUiWorker>,
    retention_tracker: &mut RetentionPruneTracker,
    now: Instant,
    cfg: &AppConfig,
    platform: &PlatformBundle,
    paths: &AppPaths,
) {
    let max_items_enabled = cfg.portable.retention.max_items > 0;
    if let Some(reason) = retention_tracker.due_reason(now, max_items_enabled) {
        match engine.prune_retention() {
            Ok(pruned) => {
                retention_tracker.mark_completed(now, reason);
                if pruned > 0
                    && let Some(worker) = active_worker.as_mut()
                {
                    let _ = worker.send(&DaemonToWorkerMsg::HistoryUpdated);
                }
                if reason == RetentionPruneReason::PeriodicMaintenance || pruned > 0 {
                    if reason == RetentionPruneReason::PeriodicMaintenance {
                        let _ = prune_transient_disk_caches(&paths.data_dir, &paths.updates_dir);
                    }
                    if active_worker.is_none() {
                        engine.checkpoint_wal_passive();
                    }
                    let _ = engine.shrink_memory();
                    platform.system.trim_allocator_caches();
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, ?reason, "daemon retention prune failed; scheduling retry");
                retention_tracker.mark_failed(now);
            }
        }
    }
}

/// Exercises the `--daemon-smoke` self-check: writes one storage item, launches and
/// tears down an ephemeral UI worker, prints the idle RSS marker, and returns success.
fn run_daemon_smoke_probe(
    engine: &CoreEngineActor,
    platform: &PlatformBundle,
    data_dir: &Path,
    event_tx: &Sender<DaemonEvent>,
    event_rx: &Receiver<DaemonEvent>,
    next_worker_id: u64,
    tray: Option<Box<dyn TrayController>>,
) -> Result<ExitCode, ClipboardXError> {
    // Verify storage write, ephemeral UI worker full launch+teardown cycle, and post-exit RSS.
    let _ = engine.create_text_item("ClipboardX thin daemon smoke item", "", None)?;
    let smoke_worker_id = next_worker_id;
    let smoke_env_overrides = resolve_worker_env_overrides(platform, false);
    let msg_tx = event_tx.clone();
    let exit_tx = event_tx.clone();
    let mut worker = spawn_ui_worker_process(
        UiWorkerSpawnRequest {
            worker_id: smoke_worker_id,
            data_dir_override: Some(data_dir),
            isolated_secret: true,
            initial_settings_tab: None,
            env_overrides: &smoke_env_overrides,
            desktop: Arc::clone(&platform.desktop),
        },
        move |worker_id, msg| {
            let _ = msg_tx.send(DaemonEvent::WorkerMessage { worker_id, msg });
        },
        move |worker_id| {
            let _ = exit_tx.send(DaemonEvent::WorkerExited { worker_id });
        },
    )
    .ok_or_else(|| {
        ClipboardXError::validation("daemon smoke test failed to spawn UI worker".to_owned())
    })?;

    let ready_deadline = Instant::now() + Duration::from_secs(18);
    let mut worker_ready = false;
    while Instant::now() < ready_deadline {
        match event_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(DaemonEvent::WorkerMessage {
                worker_id,
                msg:
                    WorkerToDaemonMsg::Notice {
                        notice:
                            DaemonNotice::Ready {
                                app_version,
                                protocol_version,
                            },
                    },
            }) if worker_id == smoke_worker_id
                && cbx_ipc::ipc::worker_ready_matches_daemon(
                    &app_version,
                    protocol_version,
                    env!("CARGO_PKG_VERSION"),
                    cbx_ipc::ipc::WORKER_IPC_PROTOCOL_VERSION,
                ) =>
            {
                worker_ready = true;
                break;
            }
            Ok(DaemonEvent::WorkerExited { worker_id }) if worker_id == smoke_worker_id => {
                break;
            }
            _ => {}
        }
    }
    shutdown_worker_gracefully(&mut worker);
    if !worker_ready {
        return Err(ClipboardXError::validation(
            "ephemeral UI worker did not signal Ready within 18s during daemon smoke test"
                .to_owned(),
        ));
    }

    let _ = engine.shrink_memory();
    platform.system.trim_allocator_caches();
    let pid = std::process::id();
    let _ = writeln!(std::io::stderr(), "CLIPBOARDX_DAEMON_SMOKE_IDLE pid={pid}");
    let _ = std::io::stderr().flush();
    // Hold briefly so external Linux CI harness can sample live `/proc/<pid>/status` VmRSS.
    let hold_ms = std::env::var("CLIPBOARDX_DAEMON_SMOKE_HOLD_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(200)
        .min(10_000);
    if hold_ms > 0 {
        thread::sleep(Duration::from_millis(hold_ms));
    }
    drop(tray);
    engine.checkpoint_wal_truncate();
    engine.shutdown();
    Ok(ExitCode::SUCCESS)
}

/// Runs the zero-GPU thin background daemon host loop.
///
/// When `smoke_mode` is `true`, exercises clipboard storage, tray initialization, a full
/// ephemeral `--ui-worker` launch/shutdown cycle, and allocator release, printing a
/// machine-readable `CLIPBOARDX_DAEMON_SMOKE_IDLE pid=<pid>` marker for CI RSS measurement.
pub fn run_thin_daemon(
    paths: AppPaths,
    cli_data_dir: Option<&Path>,
    start_minimized: bool,
    smoke_mode: bool,
    defer_startup_ready_until_worker_handshake: bool,
    before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
    on_startup_ready: impl FnOnce(),
) -> Result<ExitCode, ClipboardXError> {
    let ThinDaemonInit {
        platform,
        caps,
        config_store,
        initial_config,
        event_tx,
        event_rx,
        engine,
        _sync_credentials,
        shared_config,
        paused,
        gate,
        paste_queue,
        paste_executor,
        confidential_scrubber,
        mut vault_dek_cache,
    } = bootstrap_thin_daemon(&paths, smoke_mode, before_opening_data)?;

    let (_shutdown_guard, _wakeup_guard) =
        register_daemon_lifecycle_hooks(&platform, &paths, &engine, &event_tx);
    let has_native_wakeup_listener = _wakeup_guard.is_some();

    let DaemonOcrWatcher {
        writes_since_prune,
        ocr_registry,
        ocr_worker,
        _watcher,
    } = build_daemon_ocr_and_watcher(DaemonOcrCtx {
        platform: &platform,
        paths: &paths,
        engine: &engine,
        shared_config: &shared_config,
        initial_config: &initial_config,
        paused: &paused,
        gate: &gate,
        paste_queue: &paste_queue,
        event_tx: &event_tx,
        smoke_mode,
    });

    let mut last_hotkey_issue: Option<String> = None;
    let mut hotkey_sub = if !smoke_mode {
        register_daemon_hotkeys(
            &platform,
            &initial_config,
            caps.portal_global_shortcuts,
            None,
            &event_tx,
        )
        .ok()
    } else {
        None
    };
    let mut hotkey_push_driven = wire_hotkey_wakeup(&hotkey_sub, &platform, &event_tx);

    let mut tray: Option<Box<dyn TrayController>> = if initial_config.portable.show_tray_icon {
        let labels = build_daemon_tray_labels(false, false);
        platform.desktop.create_tray(&labels).ok()
    } else {
        None
    };
    let mut tray_push_driven = wire_tray_wakeup(&tray, &platform, &event_tx);

    let mut pending_startup_ready = Some(on_startup_ready);
    if !defer_startup_ready_until_worker_handshake
        && let Some(confirm) = pending_startup_ready.take()
    {
        confirm();
    }
    if !smoke_mode
        && let Err(err) = platform
            .desktop
            .sync_launch_at_startup(initial_config.local.launch_at_startup)
    {
        tracing::warn!(error = %err, "daemon launch-at-startup synchronization failed");
    }
    let _ = engine.shrink_memory();
    platform.system.trim_allocator_caches();

    tracing::info!(
        start_minimized,
        smoke_mode,
        "ClipboardX zero-GPU thin daemon initialized"
    );

    let mut next_worker_id: u64 = 1;
    let mut active_worker: Option<ActiveUiWorker> = None;
    let mut retiring_workers: Vec<(Child, Instant)> = Vec::new();
    let mut gpu_affinity_disabled = false;

    if smoke_mode {
        return run_daemon_smoke_probe(
            &engine,
            &platform,
            &paths.data_dir,
            &event_tx,
            &event_rx,
            next_worker_id,
            tray,
        );
    }

    if !start_minimized {
        let spawn_ctx = WorkerSpawnContext {
            platform: &platform,
            cli_data_dir,
            event_tx: &event_tx,
            gpu_affinity_disabled,
        };
        active_worker = spawn_next_ui_worker(&mut next_worker_id, &spawn_ctx, None);
    }

    let mut capsule_host =
        NativeCapsuleHost::new(&platform, &initial_config, &caps, active_worker.is_some());

    let start_instant = Instant::now();
    let mut last_otp_sweep = start_instant;
    let mut otp_sweep_armed = initial_config.portable.auto_expire_otp_seconds > 0
        && engine.has_active_otp_items().unwrap_or(true);
    let mut last_vault_sweep = start_instant;
    let mut last_tray_retry = start_instant;
    let mut retention_tracker = RetentionPruneTracker::new(start_instant);
    let mut update_scheduler = DaemonUpdateCheckScheduler::new(start_instant);
    let mut auto_sync_scheduler = AutoWebDavSyncScheduler::new(
        start_instant,
        shared_config.load().local.webdav_sync_cadence,
    );
    let mut running = true;
    let mut last_seen_revision = engine.snapshot_handle().load().revision;

    {
        let mut loop_ctx = DaemonLoopCtx {
            paths: &paths,
            cli_data_dir,
            platform: &platform,
            caps: &caps,
            config_store: &config_store,
            shared_config: &shared_config,
            paused: &paused,
            gate: &gate,
            engine: &engine,
            paste_executor: &paste_executor,
            confidential_scrubber: &confidential_scrubber,
            paste_queue: &paste_queue,
            ocr_worker: &ocr_worker,
            ocr_registry: &ocr_registry,
            event_tx: &event_tx,
            writes_since_prune: &writes_since_prune,
            has_native_wakeup_listener,
            active_worker: &mut active_worker,
            retiring_workers: &mut retiring_workers,
            next_worker_id: &mut next_worker_id,
            gpu_affinity_disabled: &mut gpu_affinity_disabled,
            capsule_host: &mut capsule_host,
            hotkey_sub: &mut hotkey_sub,
            hotkey_push_driven: &mut hotkey_push_driven,
            last_hotkey_issue: &mut last_hotkey_issue,
            tray: &mut tray,
            tray_push_driven: &mut tray_push_driven,
            vault_dek_cache: &mut vault_dek_cache,
            retention_tracker: &mut retention_tracker,
            update_scheduler: &mut update_scheduler,
            auto_sync_scheduler: &mut auto_sync_scheduler,
            otp_sweep_armed: &mut otp_sweep_armed,
            last_otp_sweep: &mut last_otp_sweep,
            last_vault_sweep: &mut last_vault_sweep,
            last_tray_retry: &mut last_tray_retry,
            last_seen_revision: &mut last_seen_revision,
            running: &mut running,
            pending_startup_ready: &mut pending_startup_ready,
        };
        drive_daemon_loop(&mut loop_ctx, &event_rx);
    }

    teardown_thin_daemon(
        &engine,
        &mut active_worker,
        &mut retiring_workers,
        capsule_host,
        hotkey_sub,
        tray,
    );
    Ok(ExitCode::SUCCESS)
}

struct ThinDaemonInit {
    platform: Arc<PlatformBundle>,
    caps: PlatformCapabilities,
    config_store: ConfigStore,
    initial_config: AppConfig,
    event_tx: Sender<DaemonEvent>,
    event_rx: Receiver<DaemonEvent>,
    engine: CoreEngineActor,
    _sync_credentials: SyncCredentialsStore,
    shared_config: Arc<ArcSwap<AppConfig>>,
    paused: Arc<AtomicBool>,
    gate: CaptureGate,
    paste_queue: Arc<Mutex<SequentialPasteQueue>>,
    paste_executor: PasteExecutor,
    confidential_scrubber: ConfidentialClipboardScrubber,
    vault_dek_cache: DaemonVaultDekCache,
}

/// Loads config, detects the platform, and spawns the single engine actor for the daemon.
fn bootstrap_thin_daemon(
    paths: &AppPaths,
    smoke_mode: bool,
    before_opening_data: impl FnOnce() -> Result<(), ClipboardXError>,
) -> Result<ThinDaemonInit, ClipboardXError> {
    ensure_runtime_dirs(paths)?;
    let suppressor = SelfWriteSuppressor::new();
    let platform = Arc::new(PlatformBundle::detect_with_suppressor(suppressor));
    let caps = platform.capabilities();

    let config_store = ConfigStore::new(paths.config_path.clone());
    let mut initial_config = config_store.load_or_default_for_os(caps.os_kind())?;
    initial_config.normalize_legacy_fields();
    cbx_config::i18n::set_locale(initial_config.portable.locale.code());

    if !smoke_mode {
        let _ = prune_stale_updates_dir(&paths.updates_dir, Duration::from_secs(60 * 60));
        let _ = prune_transient_disk_caches(&paths.data_dir, &paths.updates_dir);
    }

    platform.sync_user_app_paste_rules(&paths.data_dir, &initial_config.portable.app_paste_rules);
    if !smoke_mode && caps.daemon_requires_main_thread_event_pump() {
        platform.desktop.prepare_resident_daemon_host();
    }

    let (event_tx, event_rx): (Sender<DaemonEvent>, Receiver<DaemonEvent>) = mpsc::channel();
    let engine_tx = event_tx.clone();
    let engine_plat = Arc::clone(&platform);
    let engine_wakeup: EngineWakeup = Arc::new(move |_rev| {
        send_daemon_event(&engine_plat, &engine_tx, DaemonEvent::HistoryMutated);
    });

    let (engine, sync_credentials) = spawn_isolated_engine_actor_with_cap(
        paths,
        initial_config.clone(),
        &caps,
        smoke_mode,
        None,
        Some(engine_wakeup),
        before_opening_data,
    )?;
    let _secret_store_refs = sync_credentials.ref_count();

    let shared_config = Arc::new(ArcSwap::from_pointee(initial_config.clone()));
    let paused = Arc::new(AtomicBool::new(false));
    let gate = CaptureGate::from_config(&initial_config);
    let paste_queue = Arc::new(Mutex::new(SequentialPasteQueue::new()));
    let paste_executor = PasteExecutor::new();
    let confidential_scrubber = ConfidentialClipboardScrubber::new();
    let vault_dek_cache = DaemonVaultDekCache::default();
    Ok(ThinDaemonInit {
        platform,
        caps,
        config_store,
        initial_config,
        event_tx,
        event_rx,
        engine,
        _sync_credentials: sync_credentials,
        shared_config,
        paused,
        gate,
        paste_queue,
        paste_executor,
        confidential_scrubber,
        vault_dek_cache,
    })
}

/// Registers the daemon shutdown WAL-flush hook and single-instance wakeup listener.
fn register_daemon_lifecycle_hooks(
    platform: &Arc<PlatformBundle>,
    paths: &AppPaths,
    engine: &CoreEngineActor,
    event_tx: &Sender<DaemonEvent>,
) -> (ShutdownHookGuard, Option<Box<dyn Send>>) {
    let shutdown_engine = engine.clone();
    let shutdown_tx = event_tx.clone();
    let shutdown_plat = Arc::clone(platform);
    let shutdown_hook: ShutdownFlushHook = Arc::new(move || {
        shutdown_engine.checkpoint_wal_truncate();
        send_daemon_event(&shutdown_plat, &shutdown_tx, DaemonEvent::ShutdownSignal);
    });
    let shutdown_guard = platform.desktop.register_shutdown_flush(shutdown_hook);

    clear_stale_single_instance_wakeup(&paths.data_dir);
    let wakeup_tx = event_tx.clone();
    let wakeup_plat = Arc::clone(platform);
    let wakeup_guard = platform.desktop.start_wakeup_listener(
        &paths.data_dir,
        Arc::new(move |signal| {
            send_daemon_event(&wakeup_plat, &wakeup_tx, DaemonEvent::WakeupSignal(signal));
        }),
    );
    (shutdown_guard, wakeup_guard)
}

struct DaemonOcrCtx<'a> {
    platform: &'a Arc<PlatformBundle>,
    paths: &'a AppPaths,
    engine: &'a CoreEngineActor,
    shared_config: &'a Arc<ArcSwap<AppConfig>>,
    initial_config: &'a AppConfig,
    paused: &'a Arc<AtomicBool>,
    gate: &'a CaptureGate,
    paste_queue: &'a Arc<Mutex<SequentialPasteQueue>>,
    event_tx: &'a Sender<DaemonEvent>,
    smoke_mode: bool,
}

struct DaemonOcrWatcher {
    writes_since_prune: Arc<AtomicUsize>,
    ocr_registry: Arc<OcrRuntimeRegistry>,
    ocr_worker: LazyOcrWorker,
    _watcher: Option<Box<dyn ClipboardWatchSubscription>>,
}

/// Builds daemon OCR registry/worker state and starts the clipboard watcher unless in smoke mode.
fn build_daemon_ocr_and_watcher(ctx: DaemonOcrCtx<'_>) -> DaemonOcrWatcher {
    let ocr_in_flight = Arc::new(Mutex::new(HashSet::<ClipItemId>::new()));
    let writes_since_prune = Arc::new(AtomicUsize::new(0));
    let system_for_ocr = Arc::clone(&ctx.platform.system);
    let ocr_cmd_hook: ChildCommandConfigurator = Arc::new(move |cmd| {
        system_for_ocr.configure_background_child_command(cmd);
    });
    let ocr_registry = Arc::new(OcrRuntimeRegistry::new(
        ctx.paths.plugins_dir.clone(),
        ctx.platform.system.native_ocr_provider(),
        Some(ocr_cmd_hook),
        ctx.initial_config.local.active_ocr_plugin.as_deref(),
    ));
    let ocr_worker = if !ctx.smoke_mode {
        LazyOcrWorker::new(OcrWorkerDeps {
            platform: Arc::clone(ctx.platform),
            engine: ctx.engine.clone(),
            config: Arc::clone(ctx.shared_config),
            ocr_registry: Arc::clone(&ocr_registry),
            ocr_in_flight: Arc::clone(&ocr_in_flight),
            on_history_updated: noop_history_updated_hook(),
        })
    } else {
        LazyOcrWorker::disabled()
    };

    let queue_cap_tx = ctx.event_tx.clone();
    let queue_cap_plat = Arc::clone(ctx.platform);
    let watcher = if !ctx.smoke_mode {
        let started = start_background_clipboard_watcher(ClipboardWatcherDeps {
            platform: Arc::clone(ctx.platform),
            gate: ctx.gate.clone(),
            engine: ctx.engine.clone(),
            config: Arc::clone(ctx.shared_config),
            paused: Arc::clone(ctx.paused),
            ocr_registry: Arc::clone(&ocr_registry),
            ocr_worker: ocr_worker.clone(),
            ocr_in_flight,
            writes_since_prune: Arc::clone(&writes_since_prune),
            paste_queue: Arc::clone(ctx.paste_queue),
            on_queue_captured: Some(Arc::new(move |id| {
                send_daemon_event(
                    &queue_cap_plat,
                    &queue_cap_tx,
                    DaemonEvent::QueueClipCaptured(id),
                );
            })),
            on_history_updated: noop_history_updated_hook(),
        });
        started.log_startup_status("daemon");
        Some(started.subscription)
    } else {
        None
    };
    DaemonOcrWatcher {
        writes_since_prune,
        ocr_registry,
        ocr_worker,
        _watcher: watcher,
    }
}

/// Drives the daemon event loop until a shutdown signal clears the running flag.
fn drive_daemon_loop<F: FnOnce()>(
    loop_ctx: &mut DaemonLoopCtx<'_, F>,
    event_rx: &Receiver<DaemonEvent>,
) {
    while loop_ctx.is_running() {
        let Some(pending_events) = loop_ctx.wait_for_events(event_rx) else {
            break;
        };
        for ev in pending_events {
            loop_ctx.handle_event(ev);
        }
        loop_ctx.drain_tray_actions();
        loop_ctx.maybe_retry_tray();
        loop_ctx.drain_hotkey_events();
        loop_ctx.poll_capsule_actions();
        loop_ctx.poll_wakeup_and_scrub();
        loop_ctx.record_writes_and_mutations();
        loop_ctx.sweep_secrets();
        loop_ctx.run_scheduled_jobs();
    }
}

/// Gracefully shuts down the active UI worker, retiring workers, and engine resources.
fn teardown_thin_daemon(
    engine: &CoreEngineActor,
    active_worker: &mut Option<ActiveUiWorker>,
    retiring_workers: &mut Vec<(Child, Instant)>,
    capsule_host: NativeCapsuleHost,
    hotkey_sub: Option<Box<dyn HotkeySubscription>>,
    tray: Option<Box<dyn TrayController>>,
) {
    if let Some(mut worker) = active_worker.take() {
        shutdown_worker_gracefully(&mut worker);
    }
    terminate_all_retiring_workers(retiring_workers);
    drop(capsule_host);
    drop(hotkey_sub);
    drop(tray);
    engine.checkpoint_wal_truncate();
    engine.shutdown();
}
