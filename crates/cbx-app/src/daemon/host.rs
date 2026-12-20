//! Zero-GPU thin background daemon host keeping standby RAM in the 3-8 MiB range.
//!
//! Never initializes GPUI, wgpu, Vulkan, Mesa, EGL, or Fontconfig inside the resident process.
//! Owns the single-instance lock, sub-millisecond wakeup listener, clipboard capture & selection
//! ownership, KSNI D-Bus system tray, global hotkeys, confidential clipboard 30s scrubber,
//! serial auto-paste/autofill executor, and short-lived zeroizing vault DEK handoff cache,
//! spawning an ephemeral `--ui-worker` child process strictly while a window is needed.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cbx_engine::{AppPaths, ConfigStore, EngineWakeup};
use cbx_model::AutoWebDavSyncScheduler;
use cbx_model::{
    AppConfig, ClipItemId, ClipboardXError, HotkeyEventKind, SettingsTab, SingleInstanceWakeup,
    TrayAction,
};
use cbx_ocr::{ChildCommandConfigurator, OcrRuntimeRegistry};
use cbx_platform::{
    CaptureGate, HotkeySubscription, PlatformBundle, SelfWriteSuppressor, TrayController,
    clear_stale_single_instance_wakeup, poll_single_instance_wakeup,
};
use cbx_platform_shared::ShutdownFlushHook;
use cbx_shell_fsm::SequentialPasteQueue;
use cbx_updater::prune_stale_updates_dir;

use super::capsule_host::{CapsuleHostAction, NativeCapsuleHost};
use super::config_reload::{DaemonReloadCtx, apply_daemon_config_reload};
use super::ipc::{
    DaemonToWorkerMsg, WorkerToDaemonMsg, ZeroizedString, build_transient_autofill_secret,
    decode_autofill_action, decode_dek_hex, encode_dek_hex,
};
use super::state::{
    DAEMON_MIN_IDLE_WAIT, DaemonIdleWaitInputs, DaemonUpdateCheckScheduler, DaemonVaultDekCache,
    RetentionPruneReason, RetentionPruneTracker, WORKER_RETIRE_KILL_GRACE, WorkerDispatchPlan,
    build_daemon_tray_labels, classify_worker_slot_state, compute_daemon_idle_wait,
    compute_main_thread_daemon_pump_timeout, decide_worker_dispatch, reap_retiring_workers,
    resolve_worker_env_overrides, run_daemon_sync_once_subprocess, should_poll_wakeup_signal_file,
    should_retry_without_gpu_affinity, terminate_all_retiring_workers,
};
use super::worker_process::{
    ActiveUiWorker, UiWorkerSpawnRequest, shutdown_worker_gracefully, spawn_ui_worker_process,
};
use super::{CHECK_UPDATE_ONCE_CLI_FLAG, resolve_sibling_ui_binary};
use crate::daemon::paste_worker::PasteExecutor;
use crate::daemon::shared::{ensure_runtime_dirs, request_relaunch_on_exit};
use crate::host::background_workers::{
    ClipboardWatcherDeps, LazyOcrWorker, OcrWorkerDeps, WorkerOwnedHotkeySubscription,
    prune_transient_disk_caches, start_background_clipboard_watcher,
};
use crate::host::confidential_scrubber::ConfidentialClipboardScrubber;
use crate::host::noop_history_updated_hook;
use crate::host::storage_worker::spawn_isolated_engine_actor_with_cap;

const OTP_PURGE_INTERVAL: Duration = Duration::from_secs(5);
const VAULT_DEK_SWEEP_INTERVAL: Duration = Duration::from_secs(2);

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

struct WorkerSpawnContext<'a> {
    platform: &'a PlatformBundle,
    cli_data_dir: Option<&'a Path>,
    event_tx: &'a Sender<DaemonEvent>,
    gpu_affinity_disabled: bool,
}

fn sync_daemon_tray_labels(
    tray: &Option<Box<dyn TrayController>>,
    paused: bool,
    ignore_next_armed: bool,
) {
    if let Some(t) = tray.as_ref() {
        t.sync_labels(&build_daemon_tray_labels(paused, ignore_next_armed));
    }
}

fn apply_daemon_paused(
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

fn send_daemon_event(platform: &PlatformBundle, tx: &Sender<DaemonEvent>, ev: DaemonEvent) {
    let _ = tx.send(ev);
    platform.desktop.wake_resident_daemon_event_pump();
}

fn spawn_next_ui_worker(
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

fn dispatch_or_spawn_worker(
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

/// Runs the zero-GPU thin background daemon host loop.
///
/// When `smoke_mode` is `true`, exercises clipboard storage, tray initialization, a full
/// ephemeral `--ui-worker` launch/shutdown cycle, and working-set reclamation, printing a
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
    ensure_runtime_dirs(&paths)?;
    let suppressor = SelfWriteSuppressor::new();
    let platform = Arc::new(PlatformBundle::detect_with_suppressor(suppressor));
    let caps = platform.capabilities();

    let config_store = ConfigStore::new(paths.config_path.clone());
    let mut initial_config = config_store.load_or_default_for_os(caps.os_kind())?;
    initial_config.normalize_legacy_fields();
    crate::i18n::set_locale(initial_config.portable.locale.code());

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

    let (engine, sync_creds) = spawn_isolated_engine_actor_with_cap(
        &paths,
        initial_config.clone(),
        &caps,
        smoke_mode,
        None,
        Some(engine_wakeup),
        before_opening_data,
    )?;
    let _secret_store_refs = sync_creds.ref_count();

    let shared_config = Arc::new(ArcSwap::from_pointee(initial_config.clone()));
    let paused = Arc::new(AtomicBool::new(false));
    let gate = CaptureGate::from_config(&initial_config);
    let paste_queue = Arc::new(Mutex::new(SequentialPasteQueue::new()));
    let paste_executor = PasteExecutor::new();
    let confidential_scrubber = ConfidentialClipboardScrubber::new();
    let mut vault_dek_cache = DaemonVaultDekCache::default();

    let shutdown_engine = engine.clone();
    let shutdown_tx = event_tx.clone();
    let shutdown_plat = Arc::clone(&platform);
    let shutdown_hook: ShutdownFlushHook = Arc::new(move || {
        shutdown_engine.checkpoint_wal_truncate();
        send_daemon_event(&shutdown_plat, &shutdown_tx, DaemonEvent::ShutdownSignal);
    });
    let _shutdown_guard = platform.desktop.register_shutdown_flush(shutdown_hook);

    clear_stale_single_instance_wakeup(&paths.data_dir);
    let wakeup_tx = event_tx.clone();
    let wakeup_plat = Arc::clone(&platform);
    let _wakeup_guard = platform.desktop.start_wakeup_listener(
        &paths.data_dir,
        Arc::new(move |signal| {
            send_daemon_event(&wakeup_plat, &wakeup_tx, DaemonEvent::WakeupSignal(signal));
        }),
    );
    let has_native_wakeup_listener = _wakeup_guard.is_some();

    let ocr_in_flight = Arc::new(Mutex::new(HashSet::<ClipItemId>::new()));
    let writes_since_prune = Arc::new(AtomicUsize::new(0));
    let system_for_ocr = Arc::clone(&platform.system);
    let ocr_cmd_hook: ChildCommandConfigurator = Arc::new(move |cmd| {
        system_for_ocr.configure_background_child_command(cmd);
    });
    let ocr_registry = Arc::new(OcrRuntimeRegistry::new(
        paths.plugins_dir.clone(),
        platform.system.native_ocr_provider(),
        Some(ocr_cmd_hook),
        initial_config.local.active_ocr_plugin.as_deref(),
    ));
    let ocr_worker = if !smoke_mode {
        LazyOcrWorker::new(OcrWorkerDeps {
            platform: Arc::clone(&platform),
            engine: engine.clone(),
            config: Arc::clone(&shared_config),
            ocr_registry: Arc::clone(&ocr_registry),
            ocr_in_flight: Arc::clone(&ocr_in_flight),
            on_history_updated: noop_history_updated_hook(),
        })
    } else {
        LazyOcrWorker::disabled()
    };

    let queue_cap_tx = event_tx.clone();
    let queue_cap_plat = Arc::clone(&platform);
    let _watcher = if !smoke_mode {
        let started = start_background_clipboard_watcher(ClipboardWatcherDeps {
            platform: Arc::clone(&platform),
            gate: gate.clone(),
            engine: engine.clone(),
            config: Arc::clone(&shared_config),
            paused: Arc::clone(&paused),
            ocr_registry: Arc::clone(&ocr_registry),
            ocr_worker: ocr_worker.clone(),
            ocr_in_flight,
            writes_since_prune: Arc::clone(&writes_since_prune),
            paste_queue: Arc::clone(&paste_queue),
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
    platform.system.trim_process_working_set();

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
        // Verify storage write, ephemeral UI worker full launch+teardown cycle, and post-exit RSS.
        let _ = engine.create_text_item("ClipboardX thin daemon smoke item", "", None)?;
        let smoke_worker_id = next_worker_id;
        let smoke_env_overrides = resolve_worker_env_overrides(&platform, false);
        let msg_tx = event_tx.clone();
        let exit_tx = event_tx.clone();
        let mut worker = spawn_ui_worker_process(
            UiWorkerSpawnRequest {
                worker_id: smoke_worker_id,
                data_dir_override: Some(&paths.data_dir),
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
            ClipboardXError::Validation("daemon smoke test failed to spawn UI worker".to_owned())
        })?;

        let ready_deadline = Instant::now() + Duration::from_secs(18);
        let mut worker_ready = false;
        while Instant::now() < ready_deadline {
            match event_rx.recv_timeout(Duration::from_millis(50)) {
                Ok(DaemonEvent::WorkerMessage {
                    worker_id,
                    msg:
                        WorkerToDaemonMsg::Ready {
                            app_version,
                            protocol_version,
                        },
                }) if worker_id == smoke_worker_id
                    && super::ipc::worker_ready_matches_daemon(
                        &app_version,
                        protocol_version,
                        env!("CARGO_PKG_VERSION"),
                        super::ipc::WORKER_IPC_PROTOCOL_VERSION,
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
            return Err(ClipboardXError::Validation(
                "ephemeral UI worker did not signal Ready within 18s during daemon smoke test"
                    .to_owned(),
            ));
        }

        let _ = engine.shrink_memory();
        platform.system.trim_process_working_set();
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
        return Ok(ExitCode::SUCCESS);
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

    while running {
        reap_retiring_workers(
            &mut retiring_workers,
            Instant::now(),
            WORKER_RETIRE_KILL_GRACE,
        );
        let mut pending_events: Vec<DaemonEvent> = Vec::new();
        if caps.daemon_requires_main_thread_event_pump() {
            let cfg_now = shared_config.load();
            let pump_timeout = compute_main_thread_daemon_pump_timeout(
                capsule_host.needs_fast_poll(&cfg_now),
                capsule_host.is_visible(&cfg_now, &caps),
                active_worker.is_some() || !retiring_workers.is_empty(),
            );
            platform.desktop.pump_resident_daemon_events(pump_timeout);
            while let Ok(ev) = event_rx.try_recv() {
                pending_events.push(ev);
            }
        } else {
            let loop_now = Instant::now();
            let cfg_now = shared_config.load();
            let mut idle_wait = compute_daemon_idle_wait(DaemonIdleWaitInputs {
                has_native_wakeup_listener,
                tray_push_driven,
                hotkey_push_driven,
                capsule_needs_fast_poll: capsule_host.needs_fast_poll(&cfg_now),
                next_maintenance_in: retention_tracker
                    .next_due_in(loop_now, cfg_now.portable.retention.max_items > 0),
                next_otp_sweep_in: (cfg_now.portable.auto_expire_otp_seconds > 0
                    && otp_sweep_armed)
                    .then(|| {
                        OTP_PURGE_INTERVAL
                            .saturating_sub(loop_now.saturating_duration_since(last_otp_sweep))
                    }),
                next_vault_sweep_in: vault_dek_cache.is_populated().then(|| {
                    VAULT_DEK_SWEEP_INTERVAL
                        .saturating_sub(loop_now.saturating_duration_since(last_vault_sweep))
                }),
                next_scrubber_in: confidential_scrubber.time_until_due(loop_now),
            });
            if !retiring_workers.is_empty() {
                idle_wait = idle_wait.min(Duration::from_millis(500));
            }
            if cfg_now.portable.show_tray_icon
                && tray.is_none()
                && platform.desktop.has_tray_session_bus()
            {
                const TRAY_RETRY_INTERVAL: Duration = Duration::from_secs(5);
                let retry_in = TRAY_RETRY_INTERVAL
                    .saturating_sub(loop_now.saturating_duration_since(last_tray_retry));
                idle_wait = idle_wait.min(retry_in);
            }
            if let Some(sync_in) = auto_sync_scheduler.next_due_in(
                loop_now,
                cfg_now.local.webdav_sync_enabled,
                !cfg_now.local.webdav_endpoint_url.trim().is_empty(),
            ) {
                idle_wait = idle_wait.min(sync_in.max(DAEMON_MIN_IDLE_WAIT));
            }
            match event_rx.recv_timeout(idle_wait) {
                Ok(ev) => {
                    pending_events.push(ev);
                    while let Ok(more) = event_rx.try_recv() {
                        pending_events.push(more);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        for ev in pending_events {
            match ev {
                DaemonEvent::PollSubsystems => {}
                DaemonEvent::WakeupSignal(sig) => {
                    let msg = match sig {
                        SingleInstanceWakeup::Toggle => DaemonToWorkerMsg::TogglePanel,
                        SingleInstanceWakeup::Wake => DaemonToWorkerMsg::ShowPanel,
                        SingleInstanceWakeup::PasteSlot(slot) => {
                            let cfg_now = shared_config.load();
                            if let Err(err) =
                                crate::host::quick_paste::execute_headless_quick_paste_slot(
                                    &engine,
                                    &platform,
                                    &paste_executor,
                                    &cfg_now,
                                    &paths.paste_staging_dir,
                                    slot,
                                    None,
                                    || {
                                        let _ = event_tx.send(DaemonEvent::HistoryMutated);
                                    },
                                )
                            {
                                tracing::warn!(
                                    slot,
                                    error = %err,
                                    "daemon CLI quick-paste slot failed"
                                );
                            }
                            continue;
                        }
                    };
                    let spawn_ctx = WorkerSpawnContext {
                        platform: &platform,
                        cli_data_dir,
                        event_tx: &event_tx,
                        gpu_affinity_disabled,
                    };
                    if dispatch_or_spawn_worker(
                        &mut active_worker,
                        &mut retiring_workers,
                        &mut next_worker_id,
                        &spawn_ctx,
                        &msg,
                        None,
                    ) {
                        auto_sync_scheduler
                            .request_summon_pull_for_cfg(Instant::now(), &shared_config.load());
                    }
                }
                DaemonEvent::HistoryMutated => {
                    let cfg_now = shared_config.load();
                    otp_sweep_armed = cfg_now.portable.auto_expire_otp_seconds > 0;
                    auto_sync_scheduler
                        .note_local_mutation(Instant::now(), cfg_now.local.webdav_sync_cadence);
                    if let Some(worker) = active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::HistoryUpdated);
                    } else {
                        capsule_host.on_history_captured();
                    }
                }
                DaemonEvent::QueueClipCaptured(id) => {
                    if let Some(worker) = active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ =
                            worker.send(&DaemonToWorkerMsg::QueueClipCaptured { item_id: id.0 });
                    }
                }
                DaemonEvent::HotkeyIssueReported(message) => {
                    last_hotkey_issue = message.clone();
                    if let Some(worker) = active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::HotkeyIssue { message });
                    }
                }
                DaemonEvent::WorkerExited { worker_id } => {
                    if active_worker.as_ref().is_some_and(|w| w.id == worker_id) {
                        let mut retry_settings_tab = None;
                        let mut should_retry = false;
                        if let Some(mut worker) = active_worker.take() {
                            // Never block the daemon event loop in `child.wait()`; if the child
                            // closed stdout while still running, move it to `retiring_workers`
                            // for bounded non-blocking reaping.
                            if !matches!(worker.child.try_wait(), Ok(Some(_))) {
                                retiring_workers.push((worker.child, Instant::now()));
                            }
                            if should_retry_without_gpu_affinity(
                                worker.ready,
                                worker.used_gpu_affinity_overrides,
                                gpu_affinity_disabled,
                            ) {
                                tracing::warn!(
                                    worker_id,
                                    "UI worker exited before Ready with GPU affinity overrides; retrying with default environment"
                                );
                                gpu_affinity_disabled = true;
                                retry_settings_tab = worker.initial_settings_tab;
                                should_retry = true;
                            }
                        }
                        if should_retry {
                            let spawn_ctx = WorkerSpawnContext {
                                platform: &platform,
                                cli_data_dir,
                                event_tx: &event_tx,
                                gpu_affinity_disabled,
                            };
                            active_worker = spawn_next_ui_worker(
                                &mut next_worker_id,
                                &spawn_ctx,
                                retry_settings_tab,
                            );
                        } else {
                            platform.window_focus.set_companion_ui_pid(None);
                            let cfg_now = shared_config.load();
                            capsule_host.on_worker_exited(&platform, &cfg_now, &caps);
                            let _ = engine.shrink_memory();
                            platform.system.trim_process_working_set();
                        }
                    }
                }
                DaemonEvent::UpdateCheckFinished { succeeded } => {
                    update_scheduler.mark_finished(Instant::now(), succeeded);
                }
                DaemonEvent::AutoSyncFinished {
                    succeeded,
                    pulled_events,
                    rate_limit_secs,
                } => {
                    let cadence = shared_config.load().local.webdav_sync_cadence;
                    auto_sync_scheduler.mark_finished_with_backoff(
                        Instant::now(),
                        succeeded,
                        rate_limit_secs,
                        cadence,
                    );
                    if pulled_events > 0 {
                        let _ = engine.reload_from_storage();
                        if let Some(worker) = active_worker.as_mut() {
                            let _ = worker.send(&DaemonToWorkerMsg::HistoryUpdated);
                        }
                    }
                }
                DaemonEvent::ShutdownSignal => {
                    running = false;
                }
                DaemonEvent::WorkerMessage { worker_id, msg } => {
                    let is_current = active_worker.as_ref().is_some_and(|w| w.id == worker_id);
                    match msg {
                        WorkerToDaemonMsg::Ready {
                            app_version,
                            protocol_version,
                        } => {
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.ready = true;
                                if super::ipc::worker_ready_matches_daemon(
                                    &app_version,
                                    protocol_version,
                                    env!("CARGO_PKG_VERSION"),
                                    super::ipc::WORKER_IPC_PROTOCOL_VERSION,
                                ) {
                                    if let Some(confirm) = pending_startup_ready.take() {
                                        confirm();
                                    }
                                } else if pending_startup_ready.is_some() {
                                    tracing::error!(
                                        daemon_version = env!("CARGO_PKG_VERSION"),
                                        daemon_protocol = super::ipc::WORKER_IPC_PROTOCOL_VERSION,
                                        worker_version = %app_version,
                                        worker_protocol = protocol_version,
                                        "UI worker version/protocol mismatch; keeping .old update backups on disk"
                                    );
                                }
                                let cfg_now = shared_config.load();
                                auto_sync_scheduler
                                    .request_summon_pull_for_cfg(Instant::now(), &cfg_now);
                                capsule_host
                                    .set_worker_panel_active(true, &platform, &cfg_now, &caps);
                                if paused.load(Ordering::Acquire) {
                                    let _ = worker
                                        .send(&DaemonToWorkerMsg::PausedChanged { paused: true });
                                }
                                if let Some(issue) = last_hotkey_issue.clone() {
                                    let _ = worker.send(&DaemonToWorkerMsg::HotkeyIssue {
                                        message: Some(issue),
                                    });
                                }
                            }
                        }
                        WorkerToDaemonMsg::WriteClipboardBatch { req_id, batch } => {
                            let res = platform.write_clipboard_batch(&batch);
                            if res.is_ok() {
                                confidential_scrubber.disarm();
                            }
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, res);
                            }
                        }
                        WorkerToDaemonMsg::WriteClipboardPayload { req_id, payload } => {
                            let res = platform.write_clipboard(&payload);
                            if res.is_ok() {
                                confidential_scrubber.disarm();
                            }
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, res);
                            }
                        }
                        WorkerToDaemonMsg::WriteConfidentialText { req_id, secret } => {
                            let res = platform.write_confidential_text(secret.as_str());
                            if res.is_ok() {
                                let seq = platform.clipboard.sequence_number();
                                confidential_scrubber.arm(secret.as_str(), seq);
                            }
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, res);
                            }
                        }
                        WorkerToDaemonMsg::AutoPaste { target, label } => {
                            let plat = Arc::clone(&platform);
                            if let Err(err) = paste_executor.enqueue(move || {
                                if let Some(tok) = target
                                    && let Err(err) = plat.verify_and_paste(tok)
                                {
                                    tracing::warn!(
                                        action = %label,
                                        error = %err,
                                        "daemon auto-paste failed"
                                    );
                                }
                            }) {
                                tracing::warn!(error = %err, "failed to enqueue daemon auto-paste");
                            }
                        }
                        WorkerToDaemonMsg::AutoPasteChecked {
                            req_id,
                            target,
                            label,
                        } => {
                            let res = match target {
                                Some(tok) => platform.verify_and_paste_rapid(tok),
                                None => Err(cbx_model::PlatformError::InputSimulation(
                                    "no foreground target window for auto-paste".to_owned(),
                                )),
                            };
                            if let Err(ref err) = res {
                                tracing::warn!(
                                    action = %label,
                                    error = %err,
                                    "daemon checked auto-paste failed"
                                );
                            }
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, res);
                            }
                        }
                        WorkerToDaemonMsg::VaultAutofill {
                            target,
                            username,
                            password,
                            totp_code,
                            auto_submit,
                            action_code,
                            restore_clipboard,
                        } => {
                            let plat = Arc::clone(&platform);
                            let scrubber = confidential_scrubber.clone();
                            let wake_tx = event_tx.clone();
                            let action = decode_autofill_action(action_code);
                            let secret = build_transient_autofill_secret(
                                username,
                                password,
                                totp_code,
                                auto_submit,
                            );
                            if let Err(err) = paste_executor.enqueue(move || {
                                let degraded_copy = !plat.capabilities().auto_paste
                                    && matches!(
                                        action,
                                        cbx_platform::AutofillAction::FullSequence
                                            | cbx_platform::AutofillAction::PasswordOnly
                                    );
                                if let Err(err) =
                                    plat.autofill_secret(target, &secret, action, restore_clipboard)
                                {
                                    tracing::warn!(error = %err, "daemon vault autofill failed");
                                } else if degraded_copy {
                                    scrubber
                                        .arm(&secret.password, plat.clipboard.sequence_number());
                                    // Wake the idle daemon loop immediately so `next_scrubber_in`
                                    // shortens the sleep deadline from 60s down to the 30s scrub.
                                    send_daemon_event(&plat, &wake_tx, DaemonEvent::PollSubsystems);
                                }
                            }) {
                                tracing::warn!(error = %err, "failed to enqueue daemon autofill");
                            }
                        }
                        WorkerToDaemonMsg::CacheVaultDek { dek_hex } => {
                            if let Some(dek) = decode_dek_hex(&dek_hex) {
                                let cfg = shared_config.load();
                                vault_dek_cache.put(dek, &cfg);
                            }
                        }
                        WorkerToDaemonMsg::QueryVaultDek { req_id } => {
                            let cfg = shared_config.load();
                            let (dek_hex, remaining_ttl_ms) =
                                match vault_dek_cache.query_passive(&cfg) {
                                    Some((dek, rem_ms)) => (
                                        Some(ZeroizedString::from_zeroizing(encode_dek_hex(&dek))),
                                        rem_ms,
                                    ),
                                    None => (None, None),
                                };
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                let _ = worker.send(&DaemonToWorkerMsg::VaultDekReply {
                                    req_id,
                                    dek_hex,
                                    remaining_ttl_ms,
                                });
                            }
                        }
                        WorkerToDaemonMsg::TouchVaultActivity => {
                            let cfg = shared_config.load();
                            if !vault_dek_cache.touch_activity(&cfg)
                                && is_current
                                && let Some(worker) = active_worker.as_mut()
                            {
                                let _ = worker.send(&DaemonToWorkerMsg::VaultLocked);
                            }
                        }
                        WorkerToDaemonMsg::LockVaultSession => {
                            vault_dek_cache.clear();
                        }
                        WorkerToDaemonMsg::ReloadConfig {
                            req_id,
                            required_hotkey_slot,
                        } => {
                            let reload_res = apply_daemon_config_reload(
                                DaemonReloadCtx {
                                    config_store: &config_store,
                                    shared_config: &shared_config,
                                    caps: &caps,
                                    paths: &paths,
                                    platform: &platform,
                                    gate: &gate,
                                    paused: &paused,
                                    engine: &engine,
                                    ocr_worker: &ocr_worker,
                                    ocr_registry: &ocr_registry,
                                    vault_dek_cache: &mut vault_dek_cache,
                                    retention_tracker: &mut retention_tracker,
                                    otp_sweep_armed: &mut otp_sweep_armed,
                                    auto_sync_scheduler: &mut auto_sync_scheduler,
                                    hotkey_sub: &mut hotkey_sub,
                                    hotkey_push_driven: &mut hotkey_push_driven,
                                    last_hotkey_issue: &mut last_hotkey_issue,
                                    tray: &mut tray,
                                    tray_push_driven: &mut tray_push_driven,
                                    capsule_host: &mut capsule_host,
                                    active_worker: &mut active_worker,
                                    event_tx: &event_tx,
                                },
                                required_hotkey_slot.as_deref(),
                            );
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, reload_res);
                            }
                        }
                        WorkerToDaemonMsg::SetPaused {
                            req_id,
                            paused: next,
                        } => {
                            apply_daemon_paused(&platform, &gate, &paused, &tray, None, next);
                            let cfg_now = shared_config.load();
                            capsule_host.set_paused(next, &platform, &cfg_now, &caps);
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, Ok::<(), &str>(()));
                            }
                        }
                        WorkerToDaemonMsg::ArmIgnoreNextCopy { req_id } => {
                            gate.ignore_next_once();
                            sync_daemon_tray_labels(
                                &tray,
                                paused.load(Ordering::Acquire),
                                gate.is_ignore_next_once_armed(),
                            );
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, Ok::<(), &str>(()));
                            }
                        }
                        WorkerToDaemonMsg::SyncBarrier { req_id } => {
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, Ok::<(), &str>(()));
                            }
                        }
                        WorkerToDaemonMsg::PrepareStandbyHandoff {
                            req_id,
                            show_native_capsule,
                            capsule_bounds,
                            is_dark,
                        } => {
                            if let Ok(mut reloaded) =
                                config_store.load_or_default_for_os(caps.os_kind())
                            {
                                reloaded.normalize_legacy_fields();
                                shared_config.store(Arc::new(reloaded));
                            }
                            if show_native_capsule && let Some((bx, by, _, _)) = capsule_bounds {
                                let mut window = config_store
                                    .load_window_state()
                                    .unwrap_or_else(|_| shared_config.load().window.clone());
                                if window.remembered_capsule_origin != Some((bx, by)) {
                                    window.remembered_capsule_origin = Some((bx, by));
                                    let mut updated = (**shared_config.load()).clone();
                                    updated.window = window.clone();
                                    shared_config.store(Arc::new(updated));
                                    if let Err(err) = config_store.save_window_state(&window) {
                                        tracing::warn!(
                                            error = %err,
                                            "failed to persist handed-off native capsule origin"
                                        );
                                    }
                                }
                            }
                            let cfg_now = shared_config.load();
                            let handoff_res = capsule_host.accept_standby_handoff(
                                show_native_capsule,
                                capsule_bounds,
                                is_dark,
                                &platform,
                                &cfg_now,
                                &caps,
                            );
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                let ok = handoff_res.is_ok();
                                worker.send_ack(req_id, handoff_res);
                                if ok {
                                    worker.exiting = true;
                                }
                            }
                        }
                        WorkerToDaemonMsg::PasteQueueChanged { remaining } => {
                            let cfg_now = shared_config.load();
                            capsule_host.set_queue_remaining(remaining, &platform, &cfg_now, &caps);
                        }
                        WorkerToDaemonMsg::SetPasteQueueRecording { req_id, enabled } => {
                            let res = paste_queue
                                .lock()
                                .map(|mut q| {
                                    q.set_capture_recording(enabled);
                                })
                                .map_err(|_| {
                                    cbx_model::PlatformError::Clipboard(
                                        "daemon paste queue lock poisoned".to_owned(),
                                    )
                                });
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, res);
                            }
                        }
                        WorkerToDaemonMsg::QuitForUpdate { req_id } => {
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, Ok::<(), &str>(()));
                            }
                            running = false;
                        }
                        WorkerToDaemonMsg::QuitDaemon => {
                            running = false;
                        }
                        WorkerToDaemonMsg::RelaunchDaemon { req_id, target_exe } => {
                            request_relaunch_on_exit(target_exe.map(PathBuf::from));
                            if is_current && let Some(worker) = active_worker.as_mut() {
                                worker.send_ack(req_id, Ok::<(), &str>(()));
                            }
                            running = false;
                        }
                    }
                }
            }
        }

        // Drain OS tray actions, global hotkeys, and (only when no native wakeup socket is active)
        // fallback file wakeup signals.
        while let Some(action) = tray.as_ref().and_then(|t| t.poll_action()) {
            match action {
                TrayAction::ShowOrHide => {
                    let _ = event_tx.send(DaemonEvent::WakeupSignal(SingleInstanceWakeup::Toggle));
                }
                TrayAction::TogglePause => {
                    let next = !paused.load(Ordering::Acquire);
                    apply_daemon_paused(
                        &platform,
                        &gate,
                        &paused,
                        &tray,
                        active_worker.as_mut(),
                        next,
                    );
                    let cfg_now = shared_config.load();
                    capsule_host.set_paused(next, &platform, &cfg_now, &caps);
                }
                TrayAction::IgnoreNextCopy => {
                    gate.ignore_next_once();
                    let armed = gate.is_ignore_next_once_armed();
                    sync_daemon_tray_labels(&tray, paused.load(Ordering::Acquire), armed);
                    if let Some(worker) = active_worker.as_mut() {
                        let _ = worker.send(&DaemonToWorkerMsg::IgnoreNextCopyChanged { armed });
                    }
                }
                TrayAction::OpenSettings => {
                    let tab = Some(SettingsTab::GeneralPaste);
                    let spawn_ctx = WorkerSpawnContext {
                        platform: &platform,
                        cli_data_dir,
                        event_tx: &event_tx,
                        gpu_affinity_disabled,
                    };
                    dispatch_or_spawn_worker(
                        &mut active_worker,
                        &mut retiring_workers,
                        &mut next_worker_id,
                        &spawn_ctx,
                        &DaemonToWorkerMsg::OpenSettings { tab },
                        tab,
                    );
                }
                TrayAction::OpenMenu { .. } => {
                    let _ = event_tx.send(DaemonEvent::WakeupSignal(SingleInstanceWakeup::Wake));
                }
                TrayAction::Quit => {
                    running = false;
                }
            }
        }

        if tray.is_none()
            && shared_config.load().portable.show_tray_icon
            && last_tray_retry.elapsed() >= Duration::from_secs(5)
            && platform.desktop.has_tray_session_bus()
        {
            last_tray_retry = Instant::now();
            let labels = build_daemon_tray_labels(
                paused.load(Ordering::Acquire),
                gate.is_ignore_next_once_armed(),
            );
            if let Ok(new_tray) = platform.desktop.create_tray(&labels) {
                tray = Some(new_tray);
                tray_push_driven = wire_tray_wakeup(&tray, &platform, &event_tx);
            }
        }

        while let Some(hk) = hotkey_sub.as_ref().and_then(|s| s.poll_event()) {
            match hk {
                HotkeyEventKind::TogglePanelPressed => {
                    let _ = event_tx.send(DaemonEvent::WakeupSignal(SingleInstanceWakeup::Toggle));
                }
                HotkeyEventKind::TogglePausePressed => {
                    let next = !paused.load(Ordering::Acquire);
                    apply_daemon_paused(
                        &platform,
                        &gate,
                        &paused,
                        &tray,
                        active_worker.as_mut(),
                        next,
                    );
                    let cfg_now = shared_config.load();
                    capsule_host.set_paused(next, &platform, &cfg_now, &caps);
                }
                HotkeyEventKind::ToggleCompactPressed => {
                    if let Some(worker) = active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::ToggleCompact);
                    }
                }
                HotkeyEventKind::TogglePanelReleased => {
                    if let Some(worker) = active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::TogglePanelReleased);
                    }
                }
                HotkeyEventKind::AdvancePasteQueuePressed => {
                    if let Some(worker) = active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::AdvancePasteQueue);
                    }
                }
                HotkeyEventKind::QuickPasteSlot(slot) => {
                    let cfg_now = shared_config.load();
                    if let Err(err) = crate::host::quick_paste::execute_headless_quick_paste_slot(
                        &engine,
                        &platform,
                        &paste_executor,
                        &cfg_now,
                        &paths.paste_staging_dir,
                        slot,
                        None,
                        || {
                            let _ = event_tx.send(DaemonEvent::HistoryMutated);
                        },
                    ) {
                        tracing::warn!(
                            slot,
                            error = %err,
                            "daemon global quick-paste slot failed"
                        );
                    }
                }
            }
        }

        {
            let cfg_now = shared_config.load();
            for action in capsule_host.poll_tick(&platform, &cfg_now, &caps) {
                match action {
                    CapsuleHostAction::SummonPanel => {
                        let spawn_ctx = WorkerSpawnContext {
                            platform: &platform,
                            cli_data_dir,
                            event_tx: &event_tx,
                            gpu_affinity_disabled,
                        };
                        if dispatch_or_spawn_worker(
                            &mut active_worker,
                            &mut retiring_workers,
                            &mut next_worker_id,
                            &spawn_ctx,
                            &DaemonToWorkerMsg::ShowPanel,
                            None,
                        ) {
                            auto_sync_scheduler
                                .request_summon_pull_for_cfg(Instant::now(), &shared_config.load());
                        }
                    }
                    CapsuleHostAction::PersistOrigin { x, y } => {
                        let mut window = config_store
                            .load_window_state()
                            .unwrap_or_else(|_| shared_config.load().window.clone());
                        if window.remembered_capsule_origin != Some((x, y)) {
                            window.remembered_capsule_origin = Some((x, y));
                            let mut updated = (**shared_config.load()).clone();
                            updated.window = window.clone();
                            shared_config.store(Arc::new(updated));
                            if let Err(err) = config_store.save_window_state(&window) {
                                tracing::warn!(
                                    error = %err,
                                    "failed to persist dragged native capsule origin"
                                );
                            }
                        }
                    }
                }
            }
        }

        if should_poll_wakeup_signal_file(has_native_wakeup_listener)
            && let Some(sig) = poll_single_instance_wakeup(&paths.data_dir)
        {
            let _ = event_tx.send(DaemonEvent::WakeupSignal(sig));
        }

        let _ = confidential_scrubber.poll_and_scrub_due(&platform);

        let newly_written = writes_since_prune.swap(0, Ordering::AcqRel);
        if newly_written > 0 {
            retention_tracker.record_writes(newly_written);
            auto_sync_scheduler.note_local_mutation(
                Instant::now(),
                shared_config.load().local.webdav_sync_cadence,
            );
        }

        let now = Instant::now();
        if vault_dek_cache.is_populated()
            && now.saturating_duration_since(last_vault_sweep) >= VAULT_DEK_SWEEP_INTERVAL
        {
            last_vault_sweep = now;
            let cfg = shared_config.load();
            if vault_dek_cache.expire_if_due(&cfg)
                && let Some(worker) = active_worker.as_mut()
            {
                let _ = worker.send(&DaemonToWorkerMsg::VaultLocked);
            }
        }
        if otp_sweep_armed && now.saturating_duration_since(last_otp_sweep) >= OTP_PURGE_INTERVAL {
            last_otp_sweep = now;
            let otp_ttl = shared_config.load().portable.auto_expire_otp_seconds;
            if otp_ttl > 0 {
                let _ = engine.purge_expired_otp();
                otp_sweep_armed = engine.has_active_otp_items().unwrap_or(true);
            } else {
                otp_sweep_armed = false;
            }
        }
        let cfg_for_jobs = shared_config.load();
        let bg_update_enabled = cfg_for_jobs.local.background_auto_update;
        if active_worker.is_none() && update_scheduler.should_trigger(now, bg_update_enabled) {
            update_scheduler.mark_started();
            let data_dir_arg = cli_data_dir.map(Path::to_path_buf);
            let tx = event_tx.clone();
            let plat = Arc::clone(&platform);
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
        let auto_sync_enabled = cfg_for_jobs.local.webdav_sync_enabled;
        let auto_sync_endpoint_ok = !cfg_for_jobs.local.webdav_endpoint_url.trim().is_empty();
        if !auto_sync_scheduler.is_in_flight()
            && auto_sync_scheduler.should_trigger(now, auto_sync_enabled, auto_sync_endpoint_ok)
        {
            let (trigger_kind, dir_kind) = auto_sync_scheduler.mark_started_plan();
            let trigger_token = trigger_kind.cli_token();
            let dir_token = dir_kind.cli_token();
            let data_dir_arg = cli_data_dir.map(Path::to_path_buf);
            let tx = event_tx.clone();
            let plat = Arc::clone(&platform);
            if let Err(err) = thread::Builder::new()
                .name("clipboardx-daemon-auto-sync".to_owned())
                .spawn(move || {
                    let (succeeded, pulled_events, rate_limit_secs) =
                        run_daemon_sync_once_subprocess(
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
                    cfg_for_jobs.local.webdav_sync_cadence,
                );
            }
        }
        let max_items_enabled = shared_config.load().portable.retention.max_items > 0;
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
                            let _ =
                                prune_transient_disk_caches(&paths.data_dir, &paths.updates_dir);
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

    if let Some(mut worker) = active_worker.take() {
        shutdown_worker_gracefully(&mut worker);
    }
    terminate_all_retiring_workers(&mut retiring_workers);
    drop(capsule_host);
    drop(hotkey_sub);
    drop(tray);
    engine.checkpoint_wal_truncate();
    engine.shutdown();
    Ok(ExitCode::SUCCESS)
}
