//! Unified host-client boundary isolating `AppRuntime` and UI views from whether authoritative
//! clipboard, paste, capture-gate, and lifecycle operations execute in-process
//! ([`DirectHostClient`]) or over the anonymous stdio pipe RPC channel ([`PipeRpcHostClient`]).
//!
//! Strictly excludes `gpui_kit`, `cbx_ui_primitives`, and `mimalloc`.

use std::sync::Arc;
use std::sync::mpsc::Sender;

use cbx_engine::CoreEngineActor;
use cbx_model::AutofillAction;
use cbx_model::{
    ClipboardPayload, ClipboardWriteBatch, ForegroundWindowToken, PlatformError, SoundCue,
    VaultEntryId,
};
use cbx_platform::{CaptureGate, PlatformBundle};

use super::config_persister::{ConfigPersister, push_toast_to_slot};
use super::maintenance_worker::{MaintenanceSignal, MaintenanceWorkerHandle};
use super::paste_executor::VaultAutofillRequest;
use super::{PendingToastSlot, UiEvent, UiWakeupSlot};
use crate::daemon::paste_worker::PasteExecutor;
use std::path::PathBuf;

use crate::daemon::shared::request_relaunch_on_exit;
use crate::daemon::worker_bridge::{RelaunchRequestError, WorkerIpcClient};
use crate::host::confidential_scrubber::ConfidentialClipboardScrubber;

/// Failure category from [`HostClient::sync_config_reloaded`], used by the runtime to decide
/// whether an in-memory config rollback is safe or the change already reached disk/daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ConfigSyncError {
    /// Writing `config.toml` failed before the daemon was notified: rolling back memory is safe.
    PersistFailed(String),
    /// `config.toml` was persisted but the daemon did not confirm the reload within budget (or
    /// the IPC channel failed). The on-disk and daemon state may already reflect the new config,
    /// so the UI must not silently revert memory to a stale snapshot.
    AckUncertain(String),
}

impl std::fmt::Display for ConfigSyncError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PersistFailed(msg) | Self::AckUncertain(msg) => f.write_str(msg),
        }
    }
}

/// Uniform contract between the GUI runtime and its authoritative background host.
pub(crate) trait HostClient: Send + Sync {
    /// Returns `true` when backed by a separate resident thin daemon process.
    fn is_remote_daemon(&self) -> bool;

    /// Returns the serial FIFO paste executor owned by this host client.
    fn paste_executor(&self) -> &PasteExecutor;

    /// Notifies a remote daemon that the initial UI window has finished bootstrapping.
    fn signal_ready(&self);

    /// Writes a multi-format clipboard batch atomically with self-write loop suppression.
    fn write_clipboard_batch(&self, batch: &ClipboardWriteBatch) -> Result<(), PlatformError>;

    /// Writes a single canonical clipboard payload with self-write loop suppression.
    fn write_clipboard_payload(&self, payload: &ClipboardPayload) -> Result<(), PlatformError>;

    /// Writes a confidential vault secret and arms delayed clipboard auto-clear scrubbing.
    fn write_confidential_text(&self, secret: &str) -> Result<(), PlatformError>;

    /// Dispatches Stage-2 foreground verification and native paste keystroke injection.
    fn dispatch_auto_paste(&self, target: Option<ForegroundWindowToken>, label: &'static str);

    /// Synchronously verifies target focus and dispatches auto-paste, returning an error if
    /// IPC delivery or native keystroke injection fails.
    fn dispatch_auto_paste_sync(
        &self,
        target: Option<ForegroundWindowToken>,
        label: &'static str,
    ) -> Result<(), PlatformError>;

    /// Loads `id`'s zeroizing secret off the UI thread and executes credential autofill.
    fn dispatch_vault_autofill(
        &self,
        id: VaultEntryId,
        target: Option<ForegroundWindowToken>,
        action: AutofillAction,
        restore_clipboard: bool,
        sound_on_paste: bool,
    );

    /// Applies a locally initiated capture pause/resume state transition.
    fn set_paused(&self, paused: bool) -> Result<(), PlatformError>;

    /// Applies a daemon-pushed resume transition on the local capture gate without echoing back.
    fn resume_local_capture_gate(&self, gate: &CaptureGate);

    /// Propagates one-shot "ignore next copy" arming to the authoritative capture host.
    fn arm_ignore_next_copy(&self) -> Result<(), PlatformError>;

    /// Flushes `config_persister` and notifies a remote daemon to reload `config.toml` / state.
    fn sync_config_reloaded(
        &self,
        config_persister: &ConfigPersister,
        required_hotkey_slot: Option<&str>,
    ) -> Result<(), ConfigSyncError>;

    /// Propagates continuous sequential paste-queue recording mode to the authoritative host.
    fn set_paste_queue_recording(&self, enabled: bool) -> Result<(), PlatformError>;

    /// Reports the remaining sequential paste-queue badge count to a remote daemon's native capsule.
    fn notify_paste_queue_changed(&self, remaining: usize);

    /// Coordinates standby handoff (showing a native docked capsule if configured) before worker exit.
    fn prepare_standby_handoff(
        &self,
        show_native_capsule: bool,
        capsule_bounds: Option<(i32, i32, i32, i32)>,
        is_dark: bool,
    ) -> Result<(), PlatformError>;

    /// Synchronizes pending state before graceful process shutdown.
    fn flush_before_shutdown(&self, engine: &CoreEngineActor);

    /// Requests the entire resident application to terminate (remote daemon only).
    fn request_quit_daemon(&self);

    /// Arms a full relaunch after flushing state (in-process flag or remote daemon RPC).
    fn request_relaunch(&self) -> Result<(), RelaunchRequestError>;

    /// Arms a post-lock-release relaunch targeting an atomically replaced executable or AppImage.
    fn request_relaunch_with_target(&self, target_exe: PathBuf)
    -> Result<(), RelaunchRequestError>;

    /// Requests a remote daemon to quit cleanly so a detached installer helper can replace bundles.
    fn request_quit_for_update(&self) -> Result<(), PlatformError>;
}

/// In-process single-binary host implementation (Windows desktop and forced single-process mode).
pub(crate) struct DirectHostClient {
    pub(crate) platform: Arc<PlatformBundle>,
    pub(crate) engine: CoreEngineActor,
    pub(crate) paste_executor: PasteExecutor,
    pub(crate) confidential_scrubber: ConfidentialClipboardScrubber,
    pub(crate) maintenance_worker: Option<MaintenanceWorkerHandle>,
    pub(crate) pending_toast: PendingToastSlot,
    pub(crate) ui_tx: Sender<UiEvent>,
    pub(crate) ui_wakeup: UiWakeupSlot,
}

impl HostClient for DirectHostClient {
    fn is_remote_daemon(&self) -> bool {
        false
    }

    fn paste_executor(&self) -> &PasteExecutor {
        &self.paste_executor
    }

    fn signal_ready(&self) {}

    fn write_clipboard_batch(&self, batch: &ClipboardWriteBatch) -> Result<(), PlatformError> {
        self.platform.write_clipboard_batch(batch)
    }

    fn write_clipboard_payload(&self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        self.platform.write_clipboard(payload)
    }

    fn write_confidential_text(&self, secret: &str) -> Result<(), PlatformError> {
        if let Some(ref worker) = self.maintenance_worker {
            worker.ensure_running().map_err(|err| {
                tracing::warn!(
                    error = %err,
                    "refusing confidential clipboard write: background maintenance scrubber unavailable"
                );
                PlatformError::clipboard(format!(
                    "confidential clipboard auto-clear worker unavailable: {err}"
                ))
            })?;
        }
        self.platform.write_confidential_text(secret)?;
        let seq = self.platform.clipboard.sequence_number();
        self.confidential_scrubber.arm(secret, seq);
        if let Some(ref worker) = self.maintenance_worker
            && !worker.send(MaintenanceSignal::ScrubberArmed)
        {
            tracing::warn!(
                "maintenance worker disconnected right after confidential write; clearing clipboard immediately"
            );
            let _ = self.platform.clear_clipboard();
            self.confidential_scrubber.disarm();
            return Err(PlatformError::clipboard(
                "confidential clipboard auto-clear worker unavailable".to_owned(),
            ));
        }
        Ok(())
    }

    fn dispatch_auto_paste(&self, target: Option<ForegroundWindowToken>, label: &'static str) {
        self.paste_executor.enqueue_verify_and_paste(
            Arc::clone(&self.platform),
            target,
            label,
            Arc::clone(&self.pending_toast),
            self.ui_tx.clone(),
            Arc::clone(&self.ui_wakeup),
        );
    }

    fn dispatch_auto_paste_sync(
        &self,
        target: Option<ForegroundWindowToken>,
        _label: &'static str,
    ) -> Result<(), PlatformError> {
        let Some(tok) = target else {
            return Err(PlatformError::input_simulation(
                "no foreground target window for auto-paste".to_owned(),
            ));
        };
        self.platform.verify_and_paste_rapid(tok)
    }

    fn dispatch_vault_autofill(
        &self,
        id: VaultEntryId,
        target: Option<ForegroundWindowToken>,
        action: AutofillAction,
        restore_clipboard: bool,
        sound_on_paste: bool,
    ) {
        self.paste_executor
            .enqueue_vault_autofill(VaultAutofillRequest {
                engine: self.engine.clone(),
                platform: Arc::clone(&self.platform),
                confidential_scrubber: self.confidential_scrubber.clone(),
                id,
                token: target,
                action,
                restore: restore_clipboard,
                sound_on_paste,
                toast_slot: Arc::clone(&self.pending_toast),
                ui_tx: self.ui_tx.clone(),
                ui_wakeup: Arc::clone(&self.ui_wakeup),
            });
    }

    fn set_paused(&self, _paused: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    fn resume_local_capture_gate(&self, gate: &CaptureGate) {
        self.platform.resume_capture(gate);
    }

    fn arm_ignore_next_copy(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn sync_config_reloaded(
        &self,
        _config_persister: &ConfigPersister,
        _required_hotkey_slot: Option<&str>,
    ) -> Result<(), ConfigSyncError> {
        if let Some(ref worker) = self.maintenance_worker {
            let _ = worker.send(MaintenanceSignal::ConfigChanged);
        }
        Ok(())
    }

    fn set_paste_queue_recording(&self, _enabled: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    fn notify_paste_queue_changed(&self, _remaining: usize) {}

    fn prepare_standby_handoff(
        &self,
        _show_native_capsule: bool,
        _capsule_bounds: Option<(i32, i32, i32, i32)>,
        _is_dark: bool,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn flush_before_shutdown(&self, engine: &CoreEngineActor) {
        engine.checkpoint_wal_truncate();
    }

    fn request_quit_daemon(&self) {}

    fn request_relaunch(&self) -> Result<(), RelaunchRequestError> {
        request_relaunch_on_exit(None);
        Ok(())
    }

    fn request_relaunch_with_target(
        &self,
        target_exe: PathBuf,
    ) -> Result<(), RelaunchRequestError> {
        request_relaunch_on_exit(Some(target_exe));
        Ok(())
    }

    fn request_quit_for_update(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// Pipe-RPC host implementation backing an ephemeral `--ui-worker` spawned by `clipboardx-daemon`.
pub(crate) struct PipeRpcHostClient {
    pub(crate) ipc: Arc<WorkerIpcClient>,
    pub(crate) platform: Arc<PlatformBundle>,
    pub(crate) engine: CoreEngineActor,
    pub(crate) paste_executor: PasteExecutor,
    pub(crate) pending_toast: PendingToastSlot,
    pub(crate) ui_tx: Sender<UiEvent>,
    pub(crate) ui_wakeup: UiWakeupSlot,
}

impl HostClient for PipeRpcHostClient {
    fn is_remote_daemon(&self) -> bool {
        true
    }

    fn paste_executor(&self) -> &PasteExecutor {
        &self.paste_executor
    }

    fn signal_ready(&self) {
        self.ipc.send_ready();
    }

    fn write_clipboard_batch(&self, batch: &ClipboardWriteBatch) -> Result<(), PlatformError> {
        self.ipc.write_clipboard_batch(batch)
    }

    fn write_clipboard_payload(&self, payload: &ClipboardPayload) -> Result<(), PlatformError> {
        self.ipc.write_clipboard_payload(payload)
    }

    fn write_confidential_text(&self, secret: &str) -> Result<(), PlatformError> {
        self.ipc.write_confidential_text(secret)
    }

    fn dispatch_auto_paste(&self, target: Option<ForegroundWindowToken>, label: &'static str) {
        self.ipc.auto_paste(target, label);
    }

    fn dispatch_auto_paste_sync(
        &self,
        target: Option<ForegroundWindowToken>,
        label: &'static str,
    ) -> Result<(), PlatformError> {
        self.ipc.auto_paste_checked(target, label)
    }

    fn dispatch_vault_autofill(
        &self,
        id: VaultEntryId,
        target: Option<ForegroundWindowToken>,
        action: AutofillAction,
        restore_clipboard: bool,
        sound_on_paste: bool,
    ) {
        let ipc = Arc::clone(&self.ipc);
        let platform = Arc::clone(&self.platform);
        let engine = self.engine.clone();
        let toast_slot = Arc::clone(&self.pending_toast);
        let ui_tx = self.ui_tx.clone();
        let ui_wakeup = Arc::clone(&self.ui_wakeup);
        let toast_on_err = Arc::clone(&self.pending_toast);
        let ui_tx_on_err = self.ui_tx.clone();
        let ui_wakeup_on_err = Arc::clone(&self.ui_wakeup);
        if let Err(err) = self
            .paste_executor
            .enqueue(move || match engine.load_vault_secret(id) {
                Ok(secret) => {
                    match ipc.vault_autofill(target, &secret, action, restore_clipboard) {
                        Ok(()) => {
                            if sound_on_paste {
                                platform.system.play_sound_cue(SoundCue::PasteDispatched);
                            }
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "vault autofill IPC dispatch failed");
                            push_toast_to_slot(
                                &toast_slot,
                                &ui_tx,
                                &ui_wakeup,
                                crate::t!("vault.autofill_failed_toast", error = err.to_string())
                                    .into_owned(),
                            );
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "vault secret on-demand lookup failed");
                    push_toast_to_slot(
                        &toast_slot,
                        &ui_tx,
                        &ui_wakeup,
                        crate::t!("vault.autofill_failed_toast", error = err.to_string())
                            .into_owned(),
                    );
                }
            })
        {
            tracing::warn!(error = %err, "failed to enqueue daemon vault autofill task");
            push_toast_to_slot(
                &toast_on_err,
                &ui_tx_on_err,
                &ui_wakeup_on_err,
                crate::t!("vault.autofill_failed_toast", error = err.to_string()).into_owned(),
            );
        }
    }

    fn set_paused(&self, paused: bool) -> Result<(), PlatformError> {
        self.ipc.set_paused(paused)
    }

    fn resume_local_capture_gate(&self, gate: &CaptureGate) {
        gate.resume();
    }

    fn arm_ignore_next_copy(&self) -> Result<(), PlatformError> {
        self.ipc.arm_ignore_next_copy()
    }

    fn sync_config_reloaded(
        &self,
        config_persister: &ConfigPersister,
        required_hotkey_slot: Option<&str>,
    ) -> Result<(), ConfigSyncError> {
        config_persister
            .flush_now()
            .map_err(ConfigSyncError::PersistFailed)?;
        self.ipc
            .reload_config(required_hotkey_slot)
            .map_err(|err| ConfigSyncError::AckUncertain(err.to_string()))
    }

    fn set_paste_queue_recording(&self, enabled: bool) -> Result<(), PlatformError> {
        self.ipc.set_paste_queue_recording(enabled)
    }

    fn notify_paste_queue_changed(&self, remaining: usize) {
        self.ipc.notify_paste_queue_changed(remaining);
    }

    fn prepare_standby_handoff(
        &self,
        show_native_capsule: bool,
        capsule_bounds: Option<(i32, i32, i32, i32)>,
        is_dark: bool,
    ) -> Result<(), PlatformError> {
        self.ipc
            .prepare_standby_handoff(show_native_capsule, capsule_bounds, is_dark)
    }

    fn flush_before_shutdown(&self, _engine: &CoreEngineActor) {
        let _ = self.ipc.sync_barrier();
    }

    fn request_quit_daemon(&self) {
        self.ipc.quit_daemon();
    }

    fn request_relaunch(&self) -> Result<(), RelaunchRequestError> {
        self.ipc.relaunch_daemon(None)
    }

    fn request_relaunch_with_target(
        &self,
        target_exe: PathBuf,
    ) -> Result<(), RelaunchRequestError> {
        self.ipc.relaunch_daemon(Some(&target_exe))
    }

    fn request_quit_for_update(&self) -> Result<(), PlatformError> {
        self.ipc.quit_for_update()
    }
}
