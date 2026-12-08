//! Two-stage focus-verified paste orchestration and on-demand zeroizing vault autofill.

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;

use cbx_model::{
    ClipItemId, ClipboardPayload, ClipboardXError, ForegroundWindowToken, PasteActionMode,
    VaultEntryId,
};
use cbx_platform::{AutofillAction, PlatformBundle};

use super::config_persister::{push_toast_to_slot, toast_message_for_platform_error};
use super::{AppRuntime, PendingToastSlot, UiEvent, UiWakeupSlot};

/// Verifies that the previously restored external foreground window is active and safe before
/// emitting the native paste shortcut; degrades safely to clipboard-only copy on refusal and
/// surfaces actionable platform restriction notices via short-lived Toast.
pub(super) fn spawn_verify_and_paste(
    platform: Arc<PlatformBundle>,
    token: Option<ForegroundWindowToken>,
    label: &'static str,
    toast_slot: PendingToastSlot,
    ui_tx: Sender<UiEvent>,
    ui_wakeup: UiWakeupSlot,
) {
    let Some(target) = token else {
        tracing::debug!(
            action = label,
            "skipping simulated paste: no prior foreground window"
        );
        return;
    };
    thread::spawn(move || {
        if let Err(err) = platform.verify_and_paste(target) {
            tracing::warn!(
                action = label,
                error = %err,
                "auto-paste verify/inject failed; degrading to clipboard-only copy"
            );
            if let Some(msg) = toast_message_for_platform_error(&err) {
                push_toast_to_slot(&toast_slot, &ui_tx, &ui_wakeup, msg);
            }
        }
    });
}

impl AppRuntime {
    /// Synchronously restores OS foreground focus to the last captured external application
    /// on the UI thread (independent of AutoPaste settings, Accessibility trust, or Secure Input).
    pub fn restore_foreground_now(&self) {
        if let Some(target) = self.current_foreground_target() {
            let _ = self.platform.window_focus.restore_foreground_window(target);
        }
    }

    /// Launches Stage-2 background foreground verification and native paste injection for any
    /// queued paste action after the UI thread has hidden the panel and restored focus.
    pub fn dispatch_pending_auto_paste(&self) {
        let pending = self
            .pending_auto_paste
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some((token, label)) = pending {
            spawn_verify_and_paste(
                Arc::clone(&self.platform),
                token,
                label,
                Arc::clone(&self.pending_toast),
                self.ui_tx.clone(),
                Arc::clone(&self.ui_wakeup),
            );
        }
    }

    /// Resolves whether a paste invocation should strip rich formatting into plain text:
    /// - When `plain_by_default == false` (default): `Enter` preserves rich format, `Shift+Enter` pastes plain text.
    /// - When `plain_by_default == true`: `Enter` pastes plain text, `Shift+Enter` inverts back to rich format.
    pub const fn resolve_paste_plain_mode(plain_by_default: bool, shift_held: bool) -> bool {
        plain_by_default ^ shift_held
    }

    /// Writes `id`'s payload to the OS clipboard using the default-plain toggle XOR `shift_held`
    /// and queues Stage-2 focus restoration + paste if configured and supported.
    pub fn execute_paste(
        &self,
        id: ClipItemId,
        shift_held: bool,
        copy_only: bool,
    ) -> Result<(), ClipboardXError> {
        let cfg = self.snapshot_config();
        let effective_plain = if copy_only {
            shift_held
        } else {
            Self::resolve_paste_plain_mode(cfg.paste_plain_text_by_default, shift_held)
        };
        self.execute_paste_with_mode(id, effective_plain, copy_only)
    }

    /// Writes `id`'s canonical and same-OS native raw formats to the OS clipboard in a single
    /// lock acquisition with an explicit plain-text override.
    pub fn execute_paste_with_mode(
        &self,
        id: ClipItemId,
        effective_plain: bool,
        copy_only: bool,
    ) -> Result<(), ClipboardXError> {
        let cfg = self.snapshot_config();
        let batch = self.engine.load_write_batch(
            id,
            effective_plain,
            Some(self.cached_capabilities.os_kind()),
        )?;
        self.platform.write_clipboard_batch(&batch)?;

        let active_app = self.last_foreground_app_name();
        if self
            .engine
            .record_paste_usage(id, active_app, cfg.move_to_top_on_use)
            .unwrap_or(false)
        {
            self.notify_ui(UiEvent::HistoryUpdated);
        }

        let should_auto_paste = !copy_only
            && cfg.paste_mode == PasteActionMode::AutoPaste
            && self.capabilities().auto_paste;

        if should_auto_paste {
            let token = self.current_foreground_target();
            if let Ok(mut guard) = self.pending_auto_paste.lock() {
                *guard = Some((token, "auto-paste"));
            }
        }

        Ok(())
    }

    /// Writes an ad-hoc plain-text string (such as extracted image OCR text or merged multi-select
    /// text) to the OS clipboard and queues Stage-2 verification + paste when `AutoPaste` is enabled.
    pub fn execute_raw_text_paste(&self, plain: String) {
        let payload = ClipboardPayload::Text { plain };
        if let Err(err) = self.platform.write_clipboard(&payload) {
            tracing::warn!(error = %err, "write raw text payload failed");
            return;
        }
        let cfg = self.snapshot_config();
        let should_auto_paste =
            cfg.paste_mode == PasteActionMode::AutoPaste && self.capabilities().auto_paste;
        if should_auto_paste {
            let token = self.current_foreground_target();
            if let Ok(mut guard) = self.pending_auto_paste.lock() {
                *guard = Some((token, "raw text auto-paste"));
            }
        }
    }

    /// Loads `id`'s zeroizing [`cbx_model::VaultSecretDetail`] on demand off the GPUI render
    /// thread and runs credential autofill (or single-field paste) with RAII prior-clipboard
    /// snapshot restoration so plaintext passwords never reside in list state.
    pub fn execute_vault_autofill(&self, id: VaultEntryId, action: AutofillAction) {
        let cfg = self.snapshot_config();
        let restore = cfg.restore_clipboard_after_autofill;
        let token = self.current_foreground_target();
        let platform = Arc::clone(&self.platform);
        let engine = self.engine.clone();
        let toast_slot = Arc::clone(&self.pending_toast);
        let ui_tx = self.ui_tx.clone();
        let ui_wakeup = Arc::clone(&self.ui_wakeup);

        thread::spawn(move || {
            let secret = match engine.load_vault_secret(id) {
                Ok(secret) => secret,
                Err(err) => {
                    tracing::warn!(error = %err, "vault secret on-demand lookup failed");
                    let _ = ui_tx.send(UiEvent::HistoryUpdated);
                    super::trigger_ui_wakeup(&ui_wakeup);
                    return;
                }
            };
            if let Err(err) = platform.autofill_secret(token, &secret, action, restore) {
                tracing::warn!(error = %err, "vault autofill failed");
                if let ClipboardXError::Platform(ref perr) = err
                    && let Some(msg) = toast_message_for_platform_error(perr)
                {
                    push_toast_to_slot(&toast_slot, &ui_tx, &ui_wakeup, msg);
                }
            }
        });
    }
}
