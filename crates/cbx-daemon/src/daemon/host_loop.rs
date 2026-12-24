//! Resident daemon host loop: event dispatch, tray/hotkey/capsule polling, and maintenance.
//!
//! Keeps every per-iteration responsibility of [`super::host::run_thin_daemon`] in a focused
//! method so the event ordering stays explicit and reviewable.

use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use cbx_config::{AppPaths, ConfigStore};
use cbx_domain::{
    AppConfig, AutoWebDavSyncScheduler, HotkeyEventKind, PlatformCapabilities, SettingsTab,
    SingleInstanceWakeup, TrayAction,
};
use cbx_engine::CoreEngineActor;
use cbx_ocr::OcrRuntimeRegistry;
use cbx_platform::{
    CaptureGate, HotkeySubscription, PlatformBundle, TrayController, poll_single_instance_wakeup,
};
use cbx_shell_fsm::SequentialPasteQueue;

use super::capsule_host::{CapsuleHostAction, NativeCapsuleHost};
use super::host::{
    DaemonEvent, OTP_PURGE_INTERVAL, VAULT_DEK_SWEEP_INTERVAL, WorkerSpawnContext,
    apply_daemon_paused, dispatch_or_spawn_worker, maybe_prune_retention, maybe_spawn_auto_sync,
    maybe_spawn_update_probe, spawn_next_ui_worker, sync_daemon_tray_labels, wire_tray_wakeup,
};
use super::ipc_dispatch::{WorkerDispatchCtx, dispatch_worker_message};
use super::worker_process::ActiveUiWorker;
use cbx_ipc::ipc::{DaemonToWorkerMsg, WorkerToDaemonMsg};
use cbx_runtime::daemon::paste_worker::PasteExecutor;
use cbx_runtime::daemon::state::{
    DAEMON_MIN_IDLE_WAIT, DaemonIdleWaitInputs, DaemonUpdateCheckScheduler, DaemonVaultDekCache,
    RetentionPruneTracker, WORKER_RETIRE_KILL_GRACE, build_daemon_tray_labels,
    compute_daemon_idle_wait, compute_main_thread_daemon_pump_timeout, reap_retiring_workers,
    should_poll_wakeup_signal_file, should_retry_without_gpu_affinity,
};
use cbx_runtime::host::background_workers::LazyOcrWorker;
use cbx_runtime::host::confidential_scrubber::ConfidentialClipboardScrubber;

/// Shared handles and mutable loop state owned by [`super::host::run_thin_daemon`].
pub(super) struct DaemonLoopCtx<'a, F> {
    pub(super) paths: &'a AppPaths,
    pub(super) cli_data_dir: Option<&'a Path>,
    pub(super) platform: &'a Arc<PlatformBundle>,
    pub(super) caps: &'a PlatformCapabilities,
    pub(super) config_store: &'a ConfigStore,
    pub(super) shared_config: &'a Arc<ArcSwap<AppConfig>>,
    pub(super) paused: &'a Arc<AtomicBool>,
    pub(super) gate: &'a CaptureGate,
    pub(super) engine: &'a CoreEngineActor,
    pub(super) paste_executor: &'a PasteExecutor,
    pub(super) confidential_scrubber: &'a ConfidentialClipboardScrubber,
    pub(super) paste_queue: &'a Arc<Mutex<SequentialPasteQueue>>,
    pub(super) ocr_worker: &'a LazyOcrWorker,
    pub(super) ocr_registry: &'a Arc<OcrRuntimeRegistry>,
    pub(super) event_tx: &'a Sender<DaemonEvent>,
    pub(super) writes_since_prune: &'a Arc<AtomicUsize>,
    pub(super) has_native_wakeup_listener: bool,
    pub(super) active_worker: &'a mut Option<ActiveUiWorker>,
    pub(super) retiring_workers: &'a mut Vec<(Child, Instant)>,
    pub(super) next_worker_id: &'a mut u64,
    pub(super) gpu_affinity_disabled: &'a mut bool,
    pub(super) capsule_host: &'a mut NativeCapsuleHost,
    pub(super) hotkey_sub: &'a mut Option<Box<dyn HotkeySubscription>>,
    pub(super) hotkey_push_driven: &'a mut bool,
    pub(super) last_hotkey_issue: &'a mut Option<String>,
    pub(super) tray: &'a mut Option<Box<dyn TrayController>>,
    pub(super) tray_push_driven: &'a mut bool,
    pub(super) vault_dek_cache: &'a mut DaemonVaultDekCache,
    pub(super) retention_tracker: &'a mut RetentionPruneTracker,
    pub(super) update_scheduler: &'a mut DaemonUpdateCheckScheduler,
    pub(super) auto_sync_scheduler: &'a mut AutoWebDavSyncScheduler,
    pub(super) otp_sweep_armed: &'a mut bool,
    pub(super) last_otp_sweep: &'a mut Instant,
    pub(super) last_vault_sweep: &'a mut Instant,
    pub(super) last_tray_retry: &'a mut Instant,
    pub(super) last_seen_revision: &'a mut u64,
    pub(super) running: &'a mut bool,
    pub(super) pending_startup_ready: &'a mut Option<F>,
}

impl<F: FnOnce()> DaemonLoopCtx<'_, F> {
    pub(super) fn is_running(&self) -> bool {
        *self.running
    }

    /// Reaps retiring workers, blocks until at least one event arrives, and returns the batch.
    /// Returns `None` when every event sender has disconnected and the loop must stop.
    pub(super) fn wait_for_events(
        &mut self,
        event_rx: &Receiver<DaemonEvent>,
    ) -> Option<Vec<DaemonEvent>> {
        reap_retiring_workers(
            &mut *self.retiring_workers,
            Instant::now(),
            WORKER_RETIRE_KILL_GRACE,
        );
        let mut pending_events: Vec<DaemonEvent> = Vec::new();
        if self.caps.daemon_requires_main_thread_event_pump() {
            let cfg_now = self.shared_config.load();
            let pump_timeout = compute_main_thread_daemon_pump_timeout(
                self.capsule_host.needs_fast_poll(&cfg_now),
                self.capsule_host.is_visible(&cfg_now, self.caps),
                self.active_worker.is_some() || !self.retiring_workers.is_empty(),
            );
            self.platform
                .desktop
                .pump_resident_daemon_events(pump_timeout);
            while let Ok(ev) = event_rx.try_recv() {
                pending_events.push(ev);
            }
        } else {
            let loop_now = Instant::now();
            let cfg_now = self.shared_config.load();
            let mut idle_wait = compute_daemon_idle_wait(DaemonIdleWaitInputs {
                has_native_wakeup_listener: self.has_native_wakeup_listener,
                tray_push_driven: *self.tray_push_driven,
                hotkey_push_driven: *self.hotkey_push_driven,
                capsule_needs_fast_poll: self.capsule_host.needs_fast_poll(&cfg_now),
                next_maintenance_in: self
                    .retention_tracker
                    .next_due_in(loop_now, cfg_now.portable.retention.max_items > 0),
                next_otp_sweep_in: (cfg_now.portable.auto_expire_otp_seconds > 0
                    && *self.otp_sweep_armed)
                    .then(|| {
                        OTP_PURGE_INTERVAL.saturating_sub(
                            loop_now.saturating_duration_since(*self.last_otp_sweep),
                        )
                    }),
                next_vault_sweep_in: self.vault_dek_cache.is_populated().then(|| {
                    VAULT_DEK_SWEEP_INTERVAL
                        .saturating_sub(loop_now.saturating_duration_since(*self.last_vault_sweep))
                }),
                next_scrubber_in: self.confidential_scrubber.time_until_due(loop_now),
            });
            if !self.retiring_workers.is_empty() {
                idle_wait = idle_wait.min(Duration::from_millis(500));
            }
            if cfg_now.portable.show_tray_icon
                && self.tray.is_none()
                && self.platform.desktop.has_tray_session_bus()
            {
                const TRAY_RETRY_INTERVAL: Duration = Duration::from_secs(5);
                let retry_in = TRAY_RETRY_INTERVAL
                    .saturating_sub(loop_now.saturating_duration_since(*self.last_tray_retry));
                idle_wait = idle_wait.min(retry_in);
            }
            if let Some(sync_in) = self.auto_sync_scheduler.next_due_in(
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
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        Some(pending_events)
    }

    pub(super) fn handle_event(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::PollSubsystems => {}
            DaemonEvent::WakeupSignal(sig) => self.handle_wakeup_signal(sig),
            DaemonEvent::HistoryMutated => self.handle_history_mutated(),
            DaemonEvent::QueueClipCaptured(id) => {
                if let Some(worker) = self.active_worker.as_mut()
                    && !worker.exiting
                {
                    let _ = worker.send(&DaemonToWorkerMsg::QueueClipCaptured { item_id: id.0 });
                }
            }
            DaemonEvent::HotkeyIssueReported(message) => {
                *self.last_hotkey_issue = message.clone();
                if let Some(worker) = self.active_worker.as_mut()
                    && !worker.exiting
                {
                    let _ = worker.send(&DaemonToWorkerMsg::HotkeyIssue { message });
                }
            }
            DaemonEvent::WorkerExited { worker_id } => self.handle_worker_exited(worker_id),
            DaemonEvent::UpdateCheckFinished { succeeded } => {
                self.update_scheduler
                    .mark_finished(Instant::now(), succeeded);
            }
            DaemonEvent::AutoSyncFinished {
                succeeded,
                pulled_events,
                rate_limit_secs,
            } => self.handle_auto_sync_finished(succeeded, pulled_events, rate_limit_secs),
            DaemonEvent::ShutdownSignal => {
                *self.running = false;
            }
            DaemonEvent::WorkerMessage { worker_id, msg } => {
                self.handle_worker_message(worker_id, msg);
            }
        }
    }

    fn handle_wakeup_signal(&mut self, sig: SingleInstanceWakeup) {
        let msg = match sig {
            SingleInstanceWakeup::Toggle => DaemonToWorkerMsg::TogglePanel,
            SingleInstanceWakeup::Wake => DaemonToWorkerMsg::ShowPanel,
            SingleInstanceWakeup::PasteSlot(slot) => {
                let cfg_now = self.shared_config.load();
                if let Err(err) = cbx_runtime::host::quick_paste::execute_headless_quick_paste_slot(
                    self.engine,
                    self.platform,
                    self.paste_executor,
                    &cfg_now,
                    &self.paths.paste_staging_dir,
                    slot,
                    None,
                    || {
                        let _ = self.event_tx.send(DaemonEvent::HistoryMutated);
                    },
                ) {
                    tracing::warn!(slot, error = %err, "daemon CLI quick-paste slot failed");
                }
                return;
            }
        };
        if self.dispatch_or_spawn(&msg, None) {
            self.auto_sync_scheduler
                .request_summon_pull_for_cfg(Instant::now(), &self.shared_config.load());
        }
    }

    fn handle_history_mutated(&mut self) {
        let cfg_now = self.shared_config.load();
        *self.otp_sweep_armed = cfg_now.portable.auto_expire_otp_seconds > 0;
        let cur_revision = self.engine.snapshot_handle().load().revision;
        if cur_revision != *self.last_seen_revision {
            *self.last_seen_revision = cur_revision;
            self.auto_sync_scheduler
                .note_local_mutation(Instant::now(), cfg_now.local.webdav_sync_cadence);
        }
        if let Some(worker) = self.active_worker.as_mut()
            && !worker.exiting
        {
            let _ = worker.send(&DaemonToWorkerMsg::HistoryUpdated);
        } else {
            self.capsule_host.on_history_captured();
        }
    }

    fn handle_worker_exited(&mut self, worker_id: u64) {
        if !self
            .active_worker
            .as_ref()
            .is_some_and(|w| w.id == worker_id)
        {
            return;
        }
        let mut retry_settings_tab = None;
        let mut should_retry = false;
        if let Some(mut worker) = self.active_worker.take() {
            // Never block the daemon event loop in `child.wait()`; if the child
            // closed stdout while still running, move it to `retiring_workers`
            // for bounded non-blocking reaping.
            if !matches!(worker.child.try_wait(), Ok(Some(_))) {
                self.retiring_workers.push((worker.child, Instant::now()));
            }
            if should_retry_without_gpu_affinity(
                worker.ready,
                worker.used_gpu_affinity_overrides,
                *self.gpu_affinity_disabled,
            ) {
                tracing::warn!(
                    worker_id,
                    "UI worker exited before Ready with GPU affinity overrides; retrying with default environment"
                );
                *self.gpu_affinity_disabled = true;
                retry_settings_tab = worker.initial_settings_tab;
                should_retry = true;
            }
        }
        if should_retry {
            let spawn_ctx = WorkerSpawnContext {
                platform: self.platform,
                cli_data_dir: self.cli_data_dir,
                event_tx: self.event_tx,
                gpu_affinity_disabled: *self.gpu_affinity_disabled,
            };
            *self.active_worker =
                spawn_next_ui_worker(self.next_worker_id, &spawn_ctx, retry_settings_tab);
        } else {
            self.platform.window_focus.set_companion_ui_pid(None);
            let cfg_now = self.shared_config.load();
            self.capsule_host
                .on_worker_exited(self.platform, &cfg_now, self.caps);
            let _ = self.engine.shrink_memory();
            self.platform.system.trim_allocator_caches();
        }
    }

    fn handle_auto_sync_finished(
        &mut self,
        succeeded: bool,
        pulled_events: usize,
        rate_limit_secs: Option<u64>,
    ) {
        let cadence = self.shared_config.load().local.webdav_sync_cadence;
        self.auto_sync_scheduler.mark_finished_with_backoff(
            Instant::now(),
            succeeded,
            rate_limit_secs,
            cadence,
        );
        if pulled_events > 0 {
            let _ = self.engine.reload_from_storage();
            *self.last_seen_revision = self.engine.snapshot_handle().load().revision;
            if let Some(worker) = self.active_worker.as_mut() {
                let _ = worker.send(&DaemonToWorkerMsg::HistoryUpdated);
            }
        }
    }

    fn handle_worker_message(&mut self, worker_id: u64, msg: WorkerToDaemonMsg) {
        let is_current = self
            .active_worker
            .as_ref()
            .is_some_and(|w| w.id == worker_id);
        let mut dispatch_ctx = WorkerDispatchCtx {
            config_store: self.config_store,
            shared_config: self.shared_config,
            caps: self.caps,
            paths: self.paths,
            platform: self.platform,
            gate: self.gate,
            paused: self.paused,
            engine: self.engine,
            ocr_worker: self.ocr_worker,
            ocr_registry: self.ocr_registry,
            paste_executor: self.paste_executor,
            confidential_scrubber: self.confidential_scrubber,
            paste_queue: self.paste_queue,
            vault_dek_cache: &mut *self.vault_dek_cache,
            retention_tracker: &mut *self.retention_tracker,
            otp_sweep_armed: &mut *self.otp_sweep_armed,
            auto_sync_scheduler: &mut *self.auto_sync_scheduler,
            hotkey_sub: &mut *self.hotkey_sub,
            hotkey_push_driven: &mut *self.hotkey_push_driven,
            last_hotkey_issue: &mut *self.last_hotkey_issue,
            tray: &mut *self.tray,
            tray_push_driven: &mut *self.tray_push_driven,
            capsule_host: &mut *self.capsule_host,
            active_worker: &mut *self.active_worker,
            pending_startup_ready: &mut *self.pending_startup_ready,
            event_tx: self.event_tx,
            running: &mut *self.running,
        };
        dispatch_worker_message(&mut dispatch_ctx, is_current, msg);
    }

    fn dispatch_or_spawn(
        &mut self,
        msg: &DaemonToWorkerMsg,
        initial_settings_tab: Option<SettingsTab>,
    ) -> bool {
        let spawn_ctx = WorkerSpawnContext {
            platform: self.platform,
            cli_data_dir: self.cli_data_dir,
            event_tx: self.event_tx,
            gpu_affinity_disabled: *self.gpu_affinity_disabled,
        };
        dispatch_or_spawn_worker(
            &mut *self.active_worker,
            &mut *self.retiring_workers,
            &mut *self.next_worker_id,
            &spawn_ctx,
            msg,
            initial_settings_tab,
        )
    }

    /// Drains OS tray actions queued since the previous tick.
    pub(super) fn drain_tray_actions(&mut self) {
        while let Some(action) = self.tray.as_ref().and_then(|t| t.poll_action()) {
            match action {
                TrayAction::ShowOrHide => {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::WakeupSignal(SingleInstanceWakeup::Toggle));
                }
                TrayAction::TogglePause => {
                    let next = !self.paused.load(Ordering::Acquire);
                    apply_daemon_paused(
                        self.platform,
                        self.gate,
                        self.paused,
                        self.tray,
                        self.active_worker.as_mut(),
                        next,
                    );
                    let cfg_now = self.shared_config.load();
                    self.capsule_host
                        .set_paused(next, self.platform, &cfg_now, self.caps);
                }
                TrayAction::IgnoreNextCopy => {
                    self.gate.ignore_next_once();
                    let armed = self.gate.is_ignore_next_once_armed();
                    sync_daemon_tray_labels(self.tray, self.paused.load(Ordering::Acquire), armed);
                    if let Some(worker) = self.active_worker.as_mut() {
                        let _ = worker.send(&DaemonToWorkerMsg::IgnoreNextCopyChanged { armed });
                    }
                }
                TrayAction::OpenSettings => {
                    let tab = Some(SettingsTab::GeneralPaste);
                    self.dispatch_or_spawn(&DaemonToWorkerMsg::OpenSettings { tab }, tab);
                }
                TrayAction::OpenMenu { .. } => {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::WakeupSignal(SingleInstanceWakeup::Wake));
                }
                TrayAction::Quit => {
                    *self.running = false;
                }
            }
        }
    }

    /// Retries tray creation when the desktop session bus appears after daemon startup.
    pub(super) fn maybe_retry_tray(&mut self) {
        if self.tray.is_none()
            && self.shared_config.load().portable.show_tray_icon
            && self.last_tray_retry.elapsed() >= Duration::from_secs(5)
            && self.platform.desktop.has_tray_session_bus()
        {
            *self.last_tray_retry = Instant::now();
            let labels = build_daemon_tray_labels(
                self.paused.load(Ordering::Acquire),
                self.gate.is_ignore_next_once_armed(),
            );
            if let Ok(new_tray) = self.platform.desktop.create_tray(&labels) {
                *self.tray = Some(new_tray);
                *self.tray_push_driven = wire_tray_wakeup(self.tray, self.platform, self.event_tx);
            }
        }
    }

    /// Drains global hotkey events queued since the previous tick.
    pub(super) fn drain_hotkey_events(&mut self) {
        while let Some(hk) = self.hotkey_sub.as_ref().and_then(|s| s.poll_event()) {
            match hk {
                HotkeyEventKind::TogglePanelPressed => {
                    let _ = self
                        .event_tx
                        .send(DaemonEvent::WakeupSignal(SingleInstanceWakeup::Toggle));
                }
                HotkeyEventKind::TogglePausePressed => {
                    let next = !self.paused.load(Ordering::Acquire);
                    apply_daemon_paused(
                        self.platform,
                        self.gate,
                        self.paused,
                        self.tray,
                        self.active_worker.as_mut(),
                        next,
                    );
                    let cfg_now = self.shared_config.load();
                    self.capsule_host
                        .set_paused(next, self.platform, &cfg_now, self.caps);
                }
                HotkeyEventKind::ToggleCompactPressed => {
                    if let Some(worker) = self.active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::ToggleCompact);
                    }
                }
                HotkeyEventKind::TogglePanelReleased => {
                    if let Some(worker) = self.active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::TogglePanelReleased);
                    }
                }
                HotkeyEventKind::AdvancePasteQueuePressed => {
                    if let Some(worker) = self.active_worker.as_mut()
                        && !worker.exiting
                    {
                        let _ = worker.send(&DaemonToWorkerMsg::AdvancePasteQueue);
                    }
                }
                HotkeyEventKind::QuickPasteSlot(slot) => {
                    let cfg_now = self.shared_config.load();
                    if let Err(err) =
                        cbx_runtime::host::quick_paste::execute_headless_quick_paste_slot(
                            self.engine,
                            self.platform,
                            self.paste_executor,
                            &cfg_now,
                            &self.paths.paste_staging_dir,
                            slot,
                            None,
                            || {
                                let _ = self.event_tx.send(DaemonEvent::HistoryMutated);
                            },
                        )
                    {
                        tracing::warn!(
                            slot,
                            error = %err,
                            "daemon global quick-paste slot failed"
                        );
                    }
                }
            }
        }
    }

    /// Polls native capsule ticks and applies requested panel or origin actions.
    pub(super) fn poll_capsule_actions(&mut self) {
        let cfg_now = self.shared_config.load();
        for action in self
            .capsule_host
            .poll_tick(self.platform, &cfg_now, self.caps)
        {
            match action {
                CapsuleHostAction::SummonPanel => {
                    if self.dispatch_or_spawn(&DaemonToWorkerMsg::ShowPanel, None) {
                        self.auto_sync_scheduler.request_summon_pull_for_cfg(
                            Instant::now(),
                            &self.shared_config.load(),
                        );
                    }
                }
                CapsuleHostAction::PersistOrigin { x, y } => {
                    let mut window = self
                        .config_store
                        .load_window_state()
                        .unwrap_or_else(|_| self.shared_config.load().window.clone());
                    if window.remembered_capsule_origin != Some((x, y)) {
                        window.remembered_capsule_origin = Some((x, y));
                        let mut updated = (**self.shared_config.load()).clone();
                        updated.window = window.clone();
                        self.shared_config.store(Arc::new(updated));
                        if let Err(err) = self.config_store.save_window_state(&window) {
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

    /// Polls fallback wakeup files and scrubs confidential clipboard contents when due.
    pub(super) fn poll_wakeup_and_scrub(&mut self) {
        if should_poll_wakeup_signal_file(self.has_native_wakeup_listener)
            && let Some(sig) = poll_single_instance_wakeup(&self.paths.data_dir)
        {
            let _ = self.event_tx.send(DaemonEvent::WakeupSignal(sig));
        }
        let _ = self.confidential_scrubber.poll_and_scrub_due(self.platform);
    }

    /// Accounts newly written clipboard items toward retention and auto-sync scheduling.
    pub(super) fn record_writes_and_mutations(&mut self) {
        let newly_written = self.writes_since_prune.swap(0, Ordering::AcqRel);
        if newly_written > 0 {
            self.retention_tracker.record_writes(newly_written);
            self.auto_sync_scheduler.note_local_mutation(
                Instant::now(),
                self.shared_config.load().local.webdav_sync_cadence,
            );
        }
    }

    /// Expires cached vault DEKs and purges expired OTP items when their intervals elapse.
    pub(super) fn sweep_secrets(&mut self) {
        let now = Instant::now();
        if self.vault_dek_cache.is_populated()
            && now.saturating_duration_since(*self.last_vault_sweep) >= VAULT_DEK_SWEEP_INTERVAL
        {
            *self.last_vault_sweep = now;
            let cfg = self.shared_config.load();
            if self.vault_dek_cache.expire_if_due(&cfg)
                && let Some(worker) = self.active_worker.as_mut()
            {
                let _ = worker.send(&DaemonToWorkerMsg::VaultLocked);
            }
        }
        if *self.otp_sweep_armed
            && now.saturating_duration_since(*self.last_otp_sweep) >= OTP_PURGE_INTERVAL
        {
            *self.last_otp_sweep = now;
            let otp_ttl = self.shared_config.load().portable.auto_expire_otp_seconds;
            if otp_ttl > 0 {
                let _ = self.engine.purge_expired_otp();
                *self.otp_sweep_armed = self.engine.has_active_otp_items().unwrap_or(true);
            } else {
                *self.otp_sweep_armed = false;
            }
        }
    }

    /// Launches due background update, auto-sync, and retention maintenance jobs.
    pub(super) fn run_scheduled_jobs(&mut self) {
        let now = Instant::now();
        let cfg_for_jobs = self.shared_config.load();
        maybe_spawn_update_probe(
            self.active_worker.is_none(),
            self.update_scheduler,
            now,
            &cfg_for_jobs,
            self.cli_data_dir,
            self.event_tx,
            self.platform,
        );
        maybe_spawn_auto_sync(
            self.auto_sync_scheduler,
            now,
            &cfg_for_jobs,
            self.cli_data_dir,
            self.event_tx,
            self.platform,
        );
        maybe_prune_retention(
            self.engine,
            self.active_worker,
            self.retention_tracker,
            now,
            &self.shared_config.load(),
            self.platform,
            self.paths,
        );
    }
}
