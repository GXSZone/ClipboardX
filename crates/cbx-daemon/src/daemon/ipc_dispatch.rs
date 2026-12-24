//! Typed worker-to-daemon IPC message dispatcher for the resident thin daemon host.
//!
//! Routes [`WorkerToDaemonMsg::Command`] through a single ACK-mandatory execution path so every
//! state-mutating command variant is guaranteed at compile time to return a result and send a
//! correlated [`DaemonToWorkerMsg::Ack`], while [`WorkerToDaemonMsg::Notice`] handles one-way
//! fire-and-forget notifications separately.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use arc_swap::ArcSwap;
use cbx_config::{AppPaths, ConfigStore};
use cbx_domain::{AppConfig, AutoWebDavSyncScheduler, PlatformCapabilities};
use cbx_engine::CoreEngineActor;
use cbx_ocr::OcrRuntimeRegistry;
use cbx_platform::{CaptureGate, HotkeySubscription, PlatformBundle, TrayController};
use cbx_shell_fsm::SequentialPasteQueue;

use super::capsule_host::NativeCapsuleHost;
use super::config_reload::{DaemonReloadCtx, apply_daemon_config_reload};
use super::host::{DaemonEvent, apply_daemon_paused, send_daemon_event, sync_daemon_tray_labels};
use super::worker_process::ActiveUiWorker;
use cbx_ipc::ipc::{
    DaemonCommand, DaemonNotice, DaemonToWorkerMsg, WORKER_IPC_PROTOCOL_VERSION, WorkerToDaemonMsg,
    ZeroizedString, build_transient_autofill_secret, decode_autofill_action, decode_dek_hex,
    encode_dek_hex, worker_ready_matches_daemon,
};
use cbx_runtime::daemon::paste_worker::PasteExecutor;
use cbx_runtime::daemon::shared::request_relaunch_on_exit;
use cbx_runtime::daemon::state::{DaemonVaultDekCache, RetentionPruneTracker};
use cbx_runtime::host::background_workers::LazyOcrWorker;
use cbx_runtime::host::confidential_scrubber::ConfidentialClipboardScrubber;

pub(super) struct WorkerDispatchCtx<'a, F> {
    pub(super) config_store: &'a ConfigStore,
    pub(super) shared_config: &'a Arc<ArcSwap<AppConfig>>,
    pub(super) caps: &'a PlatformCapabilities,
    pub(super) paths: &'a AppPaths,
    pub(super) platform: &'a Arc<PlatformBundle>,
    pub(super) gate: &'a CaptureGate,
    pub(super) paused: &'a Arc<AtomicBool>,
    pub(super) engine: &'a CoreEngineActor,
    pub(super) ocr_worker: &'a LazyOcrWorker,
    pub(super) ocr_registry: &'a Arc<OcrRuntimeRegistry>,
    pub(super) paste_executor: &'a PasteExecutor,
    pub(super) confidential_scrubber: &'a ConfidentialClipboardScrubber,
    pub(super) paste_queue: &'a Arc<Mutex<SequentialPasteQueue>>,
    pub(super) vault_dek_cache: &'a mut DaemonVaultDekCache,
    pub(super) retention_tracker: &'a mut RetentionPruneTracker,
    pub(super) otp_sweep_armed: &'a mut bool,
    pub(super) auto_sync_scheduler: &'a mut AutoWebDavSyncScheduler,
    pub(super) hotkey_sub: &'a mut Option<Box<dyn HotkeySubscription>>,
    pub(super) hotkey_push_driven: &'a mut bool,
    pub(super) last_hotkey_issue: &'a mut Option<String>,
    pub(super) tray: &'a mut Option<Box<dyn TrayController>>,
    pub(super) tray_push_driven: &'a mut bool,
    pub(super) capsule_host: &'a mut NativeCapsuleHost,
    pub(super) active_worker: &'a mut Option<ActiveUiWorker>,
    pub(super) pending_startup_ready: &'a mut Option<F>,
    pub(super) event_tx: &'a Sender<DaemonEvent>,
    pub(super) running: &'a mut bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommandPostAckEffect {
    None,
    MarkWorkerExiting,
    StopDaemonLoop,
}

/// Dispatches a single decoded [`WorkerToDaemonMsg`] frame against the resident daemon state.
pub(super) fn dispatch_worker_message<F: FnOnce()>(
    ctx: &mut WorkerDispatchCtx<'_, F>,
    is_current: bool,
    msg: WorkerToDaemonMsg,
) {
    if !is_current {
        // Retired worker generation: never execute state-mutating commands or send ACKs.
        return;
    }
    match msg {
        WorkerToDaemonMsg::Command { req_id, command } => {
            let outcome = execute_daemon_command(ctx, command);
            let ack_res = match &outcome {
                Ok(_) => Ok(()),
                Err(err) => Err(err.as_str()),
            };
            if is_current && let Some(worker) = ctx.active_worker.as_mut() {
                worker.send_ack(req_id, ack_res);
                if matches!(outcome, Ok(CommandPostAckEffect::MarkWorkerExiting)) {
                    worker.exiting = true;
                }
            }
            if matches!(outcome, Ok(CommandPostAckEffect::StopDaemonLoop)) {
                *ctx.running = false;
            }
        }
        WorkerToDaemonMsg::QueryVaultDek { req_id } => {
            let cfg = ctx.shared_config.load();
            let (dek_hex, remaining_ttl_ms) = match ctx.vault_dek_cache.query_passive(&cfg) {
                Some((dek, rem_ms)) => (
                    Some(ZeroizedString::from_zeroizing(encode_dek_hex(&dek))),
                    rem_ms,
                ),
                None => (None, None),
            };
            if is_current && let Some(worker) = ctx.active_worker.as_mut() {
                let _ = worker.send(&DaemonToWorkerMsg::VaultDekReply {
                    req_id,
                    dek_hex,
                    remaining_ttl_ms,
                });
            }
        }
        WorkerToDaemonMsg::Notice { notice } => {
            handle_daemon_notice(ctx, is_current, notice);
        }
    }
}

fn execute_daemon_command<F: FnOnce()>(
    ctx: &mut WorkerDispatchCtx<'_, F>,
    command: DaemonCommand,
) -> Result<CommandPostAckEffect, String> {
    match command {
        DaemonCommand::WriteClipboardBatch { batch } => {
            ctx.platform
                .write_clipboard_batch(&batch)
                .map_err(|err| err.to_string())?;
            ctx.confidential_scrubber.disarm();
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::WriteClipboardPayload { payload } => {
            ctx.platform
                .write_clipboard(&payload)
                .map_err(|err| err.to_string())?;
            ctx.confidential_scrubber.disarm();
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::WriteConfidentialText { secret } => {
            ctx.platform
                .write_confidential_text(secret.as_str())
                .map_err(|err| err.to_string())?;
            let seq = ctx.platform.clipboard.sequence_number();
            ctx.confidential_scrubber.arm(secret.as_str(), seq);
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::AutoPasteChecked { target, label } => {
            let res = match target {
                Some(tok) => ctx.platform.verify_and_paste_rapid(tok),
                None => Err(cbx_domain::PlatformError::input_simulation(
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
            res.map_err(|err| err.to_string())?;
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::ReloadConfig {
            required_hotkey_slot,
        } => {
            apply_daemon_config_reload(
                DaemonReloadCtx {
                    config_store: ctx.config_store,
                    shared_config: ctx.shared_config,
                    caps: ctx.caps,
                    paths: ctx.paths,
                    platform: ctx.platform,
                    gate: ctx.gate,
                    paused: ctx.paused,
                    engine: ctx.engine,
                    ocr_worker: ctx.ocr_worker,
                    ocr_registry: ctx.ocr_registry,
                    vault_dek_cache: ctx.vault_dek_cache,
                    retention_tracker: ctx.retention_tracker,
                    otp_sweep_armed: ctx.otp_sweep_armed,
                    auto_sync_scheduler: ctx.auto_sync_scheduler,
                    hotkey_sub: ctx.hotkey_sub,
                    hotkey_push_driven: ctx.hotkey_push_driven,
                    last_hotkey_issue: ctx.last_hotkey_issue,
                    tray: ctx.tray,
                    tray_push_driven: ctx.tray_push_driven,
                    capsule_host: ctx.capsule_host,
                    active_worker: ctx.active_worker,
                    event_tx: ctx.event_tx,
                },
                required_hotkey_slot.as_deref(),
            )?;
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::SetPaused { paused: next } => {
            apply_daemon_paused(ctx.platform, ctx.gate, ctx.paused, ctx.tray, None, next);
            let cfg_now = ctx.shared_config.load();
            ctx.capsule_host
                .set_paused(next, ctx.platform, &cfg_now, ctx.caps);
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::ArmIgnoreNextCopy => {
            ctx.gate.ignore_next_once();
            sync_daemon_tray_labels(
                ctx.tray,
                ctx.paused.load(Ordering::Acquire),
                ctx.gate.is_ignore_next_once_armed(),
            );
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::SyncBarrier => Ok(CommandPostAckEffect::None),
        DaemonCommand::PrepareStandbyHandoff {
            show_native_capsule,
            capsule_bounds,
            is_dark,
        } => {
            if let Ok(mut reloaded) = ctx.config_store.load_or_default_for_os(ctx.caps.os_kind()) {
                reloaded.normalize_legacy_fields();
                ctx.shared_config.store(Arc::new(reloaded));
            }
            if show_native_capsule && let Some((bx, by, _, _)) = capsule_bounds {
                let mut window = ctx
                    .config_store
                    .load_window_state()
                    .unwrap_or_else(|_| ctx.shared_config.load().window.clone());
                if window.remembered_capsule_origin != Some((bx, by)) {
                    window.remembered_capsule_origin = Some((bx, by));
                    let mut updated = (**ctx.shared_config.load()).clone();
                    updated.window = window.clone();
                    ctx.shared_config.store(Arc::new(updated));
                    if let Err(err) = ctx.config_store.save_window_state(&window) {
                        tracing::warn!(
                            error = %err,
                            "failed to persist handed-off native capsule origin"
                        );
                    }
                }
            }
            let cfg_now = ctx.shared_config.load();
            ctx.capsule_host
                .accept_standby_handoff(
                    show_native_capsule,
                    capsule_bounds,
                    is_dark,
                    ctx.platform,
                    &cfg_now,
                    ctx.caps,
                )
                .map_err(|err| err.to_string())?;
            Ok(CommandPostAckEffect::MarkWorkerExiting)
        }
        DaemonCommand::SetPasteQueueRecording { enabled } => {
            ctx.paste_queue
                .lock()
                .map(|mut q| {
                    q.set_capture_recording(enabled);
                })
                .map_err(|_| "daemon paste queue lock poisoned".to_owned())?;
            Ok(CommandPostAckEffect::None)
        }
        DaemonCommand::QuitForUpdate => Ok(CommandPostAckEffect::StopDaemonLoop),
        DaemonCommand::RelaunchDaemon { target_exe } => {
            request_relaunch_on_exit(target_exe.map(PathBuf::from));
            Ok(CommandPostAckEffect::StopDaemonLoop)
        }
    }
}

fn handle_daemon_notice<F: FnOnce()>(
    ctx: &mut WorkerDispatchCtx<'_, F>,
    is_current: bool,
    notice: DaemonNotice,
) {
    match notice {
        DaemonNotice::Ready {
            app_version,
            protocol_version,
        } => {
            if is_current && let Some(worker) = ctx.active_worker.as_mut() {
                worker.ready = true;
                if worker_ready_matches_daemon(
                    &app_version,
                    protocol_version,
                    env!("CARGO_PKG_VERSION"),
                    WORKER_IPC_PROTOCOL_VERSION,
                ) {
                    if let Some(confirm) = ctx.pending_startup_ready.take() {
                        confirm();
                    }
                } else if ctx.pending_startup_ready.is_some() {
                    tracing::error!(
                        daemon_version = env!("CARGO_PKG_VERSION"),
                        daemon_protocol = WORKER_IPC_PROTOCOL_VERSION,
                        worker_version = %app_version,
                        worker_protocol = protocol_version,
                        "UI worker version/protocol mismatch; keeping .old update backups on disk"
                    );
                }
                let cfg_now = ctx.shared_config.load();
                ctx.auto_sync_scheduler
                    .request_summon_pull_for_cfg(Instant::now(), &cfg_now);
                ctx.capsule_host
                    .set_worker_panel_active(true, ctx.platform, &cfg_now, ctx.caps);
                if ctx.paused.load(Ordering::Acquire) {
                    let _ = worker.send(&DaemonToWorkerMsg::PausedChanged { paused: true });
                }
                if let Some(issue) = ctx.last_hotkey_issue.clone() {
                    let _ = worker.send(&DaemonToWorkerMsg::HotkeyIssue {
                        message: Some(issue),
                    });
                }
            }
        }
        DaemonNotice::AutoPaste { target, label } => {
            let plat = Arc::clone(ctx.platform);
            if let Err(err) = ctx.paste_executor.enqueue(move || {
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
        DaemonNotice::VaultAutofill {
            target,
            username,
            password,
            totp_code,
            auto_submit,
            action_code,
            restore_clipboard,
        } => {
            let plat = Arc::clone(ctx.platform);
            let scrubber = ctx.confidential_scrubber.clone();
            let wake_tx = ctx.event_tx.clone();
            let action = decode_autofill_action(action_code);
            let secret =
                build_transient_autofill_secret(username, password, totp_code, auto_submit);
            if let Err(err) = ctx.paste_executor.enqueue(move || {
                let degraded_copy = !plat.capabilities().auto_paste
                    && matches!(
                        action,
                        cbx_domain::AutofillAction::FullSequence
                            | cbx_domain::AutofillAction::PasswordOnly
                    );
                if let Err(err) = plat.autofill_secret(target, &secret, action, restore_clipboard) {
                    tracing::warn!(error = %err, "daemon vault autofill failed");
                } else if degraded_copy {
                    scrubber.arm(&secret.password, plat.clipboard.sequence_number());
                    // Wake the idle daemon loop immediately so `next_scrubber_in`
                    // shortens the sleep deadline from 60s down to the 30s scrub.
                    send_daemon_event(&plat, &wake_tx, DaemonEvent::PollSubsystems);
                }
            }) {
                tracing::warn!(error = %err, "failed to enqueue daemon autofill");
            }
        }
        DaemonNotice::CacheVaultDek { dek_hex } => {
            if let Some(dek) = decode_dek_hex(&dek_hex) {
                let cfg = ctx.shared_config.load();
                ctx.vault_dek_cache.put(dek, &cfg);
            }
        }
        DaemonNotice::TouchVaultActivity => {
            let cfg = ctx.shared_config.load();
            if !ctx.vault_dek_cache.touch_activity(&cfg)
                && is_current
                && let Some(worker) = ctx.active_worker.as_mut()
            {
                let _ = worker.send(&DaemonToWorkerMsg::VaultLocked);
            }
        }
        DaemonNotice::LockVaultSession => {
            ctx.vault_dek_cache.clear();
        }
        DaemonNotice::PasteQueueChanged { remaining } => {
            let cfg_now = ctx.shared_config.load();
            ctx.capsule_host
                .set_queue_remaining(remaining, ctx.platform, &cfg_now, ctx.caps);
        }
        DaemonNotice::QuitDaemon => {
            *ctx.running = false;
        }
    }
}
