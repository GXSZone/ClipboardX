//! Transactional configuration reload handler for the resident thin daemon.
//!
//! Synchronizes `config.toml` changes across engine, OCR, vault DEK cache, retention/OTP
//! schedulers, global hotkeys, launch-at-startup registration, tray labels, and native standby
//! capsule, rolling back hotkey or autostart mutations cleanly when OS registration fails.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::Instant;

use arc_swap::ArcSwap;
use cbx_config::{AppPaths, ConfigStore};
use cbx_domain::{AutoWebDavSyncScheduler, PlatformCapabilities};
use cbx_engine::CoreEngineActor;
use cbx_ocr::OcrRuntimeRegistry;
use cbx_platform::{CaptureGate, HotkeySubscription, PlatformBundle, TrayController};

use super::capsule_host::NativeCapsuleHost;
use super::host::{DaemonEvent, register_daemon_hotkeys, wire_hotkey_wakeup, wire_tray_wakeup};
use super::worker_process::ActiveUiWorker;
use cbx_ipc::ipc::DaemonToWorkerMsg;
use cbx_runtime::daemon::state::{
    DaemonVaultDekCache, RetentionPruneTracker, build_daemon_tray_labels,
    parse_required_hotkey_slot,
};
use cbx_runtime::host::background_workers::LazyOcrWorker;

pub(super) struct DaemonReloadCtx<'a> {
    pub(super) config_store: &'a ConfigStore,
    pub(super) shared_config: &'a Arc<ArcSwap<cbx_domain::AppConfig>>,
    pub(super) caps: &'a PlatformCapabilities,
    pub(super) paths: &'a AppPaths,
    pub(super) platform: &'a Arc<PlatformBundle>,
    pub(super) gate: &'a CaptureGate,
    pub(super) paused: &'a AtomicBool,
    pub(super) engine: &'a CoreEngineActor,
    pub(super) ocr_worker: &'a LazyOcrWorker,
    pub(super) ocr_registry: &'a Arc<OcrRuntimeRegistry>,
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
    pub(super) event_tx: &'a Sender<DaemonEvent>,
}

/// Applies a freshly persisted `config.toml` snapshot inside the resident daemon, returning
/// `Err(reason)` if a required hotkey binding or launch-at-startup registration failed (after
/// rolling back the failed setting on disk and in memory).
pub(super) fn apply_daemon_config_reload(
    ctx: DaemonReloadCtx<'_>,
    required_hotkey_slot: Option<&str>,
) -> Result<(), String> {
    let mut reloaded = ctx
        .config_store
        .load_or_default_for_os(ctx.caps.os_kind())
        .map_err(|err| err.to_string())?;
    reloaded.normalize_legacy_fields();
    let prev = ctx.shared_config.load();
    let mut apply_err: Option<String> = None;

    cbx_config::i18n::set_locale(reloaded.portable.locale.code());
    ctx.gate.update_from_config(&reloaded);
    ctx.platform
        .sync_user_app_paste_rules(&ctx.paths.data_dir, &reloaded.portable.app_paste_rules);
    let _ = ctx.engine.update_config(reloaded.clone());

    if reloaded.local.active_ocr_plugin != prev.local.active_ocr_plugin {
        ctx.ocr_worker.release_warm_worker();
        ctx.ocr_registry
            .refresh(reloaded.local.active_ocr_plugin.as_deref());
    }

    if reloaded.local.launch_at_startup != prev.local.launch_at_startup
        && let Err(err) = ctx
            .platform
            .desktop
            .sync_launch_at_startup(reloaded.local.launch_at_startup)
    {
        tracing::warn!(
            error = %err,
            "daemon launch-at-startup update failed; rolling back"
        );
        reloaded.local.launch_at_startup = prev.local.launch_at_startup;
        let _ = ctx.config_store.save(&reloaded);
        apply_err = Some(err.to_string());
    }

    if ctx.vault_dek_cache.expire_if_due(&reloaded)
        && let Some(worker) = ctx.active_worker.as_mut()
    {
        let _ = worker.send(&DaemonToWorkerMsg::VaultLocked);
    }

    let retention_tightened = reloaded.portable.retention.max_items
        != prev.portable.retention.max_items
        || reloaded.portable.retention.max_days != prev.portable.retention.max_days;
    if retention_tightened {
        ctx.retention_tracker.force_startup_or_config_sweep();
    }
    if reloaded.portable.auto_expire_otp_seconds != prev.portable.auto_expire_otp_seconds {
        *ctx.otp_sweep_armed = reloaded.portable.auto_expire_otp_seconds > 0;
    }
    if reloaded.local.webdav_sync_enabled && !prev.local.webdav_sync_enabled {
        ctx.auto_sync_scheduler
            .arm_soon(Instant::now(), reloaded.local.webdav_sync_cadence);
    }
    if reloaded.local.webdav_sync_cadence != prev.local.webdav_sync_cadence {
        ctx.auto_sync_scheduler
            .on_cadence_changed(Instant::now(), reloaded.local.webdav_sync_cadence);
    }

    let hotkeys_changed = cbx_platform::GlobalHotkeySlots::from_config(&prev)
        != cbx_platform::GlobalHotkeySlots::from_config(&reloaded);
    if hotkeys_changed {
        drop(ctx.hotkey_sub.take());
        *ctx.last_hotkey_issue = None;
        if let Some(worker) = ctx.active_worker.as_mut()
            && !worker.exiting
        {
            let _ = worker.send(&DaemonToWorkerMsg::HotkeyIssue { message: None });
        }
        let req_event = parse_required_hotkey_slot(required_hotkey_slot);
        // Use the same registration mode as startup: on Wayland portal global shortcuts, the
        // blocking CreateSession/BindShortcuts D-Bus round-trips must run on the worker-owned
        // thread instead of stalling the daemon event loop for up to tens of seconds.
        let async_portal = ctx.caps.portal_global_shortcuts;
        match register_daemon_hotkeys(
            ctx.platform,
            &reloaded,
            async_portal,
            req_event,
            ctx.event_tx,
        ) {
            Ok(sub) => *ctx.hotkey_sub = Some(sub),
            Err(err) => {
                *ctx.hotkey_sub =
                    register_daemon_hotkeys(ctx.platform, &prev, async_portal, None, ctx.event_tx)
                        .ok();
                reloaded.portable.toggle_hotkey = prev.portable.toggle_hotkey.clone();
                reloaded.portable.compact_hotkey = prev.portable.compact_hotkey.clone();
                reloaded.portable.pause_hotkey = prev.portable.pause_hotkey.clone();
                reloaded.portable.queue_paste_hotkey = prev.portable.queue_paste_hotkey.clone();
                reloaded.portable.quick_paste_hotkey_prefix =
                    prev.portable.quick_paste_hotkey_prefix;
                let _ = ctx.config_store.save(&reloaded);
                apply_err = Some(err);
            }
        }
        *ctx.hotkey_push_driven = wire_hotkey_wakeup(ctx.hotkey_sub, ctx.platform, ctx.event_tx);
    }

    if reloaded.portable.show_tray_icon {
        let labels = build_daemon_tray_labels(
            ctx.paused.load(Ordering::Acquire),
            ctx.gate.is_ignore_next_once_armed(),
        );
        if let Some(t) = ctx.tray.as_ref() {
            t.sync_labels(&labels);
        } else {
            *ctx.tray = ctx.platform.desktop.create_tray(&labels).ok();
            *ctx.tray_push_driven = wire_tray_wakeup(ctx.tray, ctx.platform, ctx.event_tx);
        }
    } else {
        *ctx.tray = None;
        *ctx.tray_push_driven = true;
    }

    ctx.capsule_host
        .on_config_reloaded(ctx.platform, &reloaded, ctx.caps);
    ctx.shared_config.store(Arc::new(reloaded));
    match apply_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}
