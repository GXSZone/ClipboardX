//! Runtime orchestration for the sequential paste queue: batch loading from multi-select,
//! continuous copy-capture enqueueing, deletion synchronization, and step-by-step verified paste.

use std::sync::Arc;

use cbx_model::{ClipItemId, PasteActionMode};
use cbx_shell_fsm::{PasteQueueSnapshot, QueueAdvanceOutcome};

use super::paste_executor::attach_dual_channel_staged_image;
use super::{AppRuntime, UiEvent};

impl AppRuntime {
    /// Returns a lock-free point-in-time snapshot of the sequential paste queue for history chrome
    /// and standby floating capsule progress badges.
    pub fn paste_queue_snapshot(&self) -> PasteQueueSnapshot {
        self.paste_queue
            .lock()
            .map(|q| q.snapshot())
            .unwrap_or_default()
    }

    /// Loads an ordered batch of clip IDs into the sequential paste queue, resets the cursor to
    /// the first slot, displays an instructional Toast, and notifies open UI surfaces.
    pub fn enqueue_sequential_paste(&self, ordered_ids: Vec<ClipItemId>) -> usize {
        if ordered_ids.is_empty() {
            return 0;
        }
        let total = self
            .paste_queue
            .lock()
            .map(|mut q| q.load_batch(ordered_ids))
            .unwrap_or(0);
        if total > 0 {
            let hotkey = self.snapshot_config().queue_paste_hotkey.clone();
            self.push_toast(
                crate::t!("queue.enqueued_toast", total = total, hotkey = hotkey).into_owned(),
            );
            self.notify_ui(UiEvent::HistoryUpdated);
        }
        total
    }

    /// Toggles continuous copy-capture enqueue mode, returning the new recording flag.
    pub fn toggle_sequential_queue_recording(&self) -> bool {
        let next = self
            .paste_queue
            .lock()
            .map(|mut q| {
                let target = !q.snapshot().capture_recording;
                q.set_capture_recording(target)
            })
            .unwrap_or(false);
        if next {
            self.push_toast(crate::t!("queue.recording_on_toast").into_owned());
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        next
    }

    /// Clears all items and disarms continuous recording on the sequential paste queue.
    pub fn clear_sequential_paste_queue(&self) {
        let was_active = self
            .paste_queue
            .lock()
            .map(|mut q| {
                let active = q.snapshot().is_active();
                q.clear();
                active
            })
            .unwrap_or(false);
        if was_active {
            self.push_toast(crate::t!("queue.cleared_toast").into_owned());
        }
        self.notify_ui(UiEvent::HistoryUpdated);
    }

    /// Removes a deleted clip ID from the sequential paste queue while keeping its cursor aligned.
    pub fn notify_clip_deleted_for_queue(&self, id: ClipItemId) {
        let changed = self
            .paste_queue
            .lock()
            .map(|mut q| q.remove_deleted_item(id))
            .unwrap_or(false);
        if changed {
            self.notify_ui(UiEvent::HistoryUpdated);
        }
    }

    /// Reconciles queued item IDs against the current live history snapshot after bulk pruning.
    pub fn reconcile_paste_queue_against_snapshot(&self) {
        let snap = self.render_snapshot();
        let changed = self
            .paste_queue
            .lock()
            .map(|mut q| {
                if q.items().is_empty() {
                    return false;
                }
                let missing: Vec<ClipItemId> = q
                    .items()
                    .iter()
                    .copied()
                    .filter(|qid| !snap.clips.iter().any(|row| row.id == *qid))
                    .collect();
                let mut removed = false;
                for id in missing {
                    if q.remove_deleted_item(id) {
                        removed = true;
                    }
                }
                removed
            })
            .unwrap_or(false);
        if changed {
            self.notify_ui(UiEvent::HistoryUpdated);
        }
    }

    /// Pops and pastes the next item in the sequential paste queue directly into the active
    /// external target window, updating the capsule progress badge and emitting a completion Toast
    /// once the final queued item is dispatched.
    pub fn advance_sequential_paste_queue(&self) -> QueueAdvanceOutcome {
        let outcome = self
            .paste_queue
            .lock()
            .map(|mut q| q.advance())
            .unwrap_or(QueueAdvanceOutcome::Empty);

        let (item_id, completed_total) = match outcome {
            QueueAdvanceOutcome::Empty => return QueueAdvanceOutcome::Empty,
            QueueAdvanceOutcome::Advanced { item_id, .. } => (item_id, None),
            QueueAdvanceOutcome::Completed {
                item_id,
                completed_total,
            } => (item_id, Some(completed_total)),
        };

        let token = if !self.platform.window_focus.is_own_process_foreground() {
            let live_tok = self.platform.window_focus.capture_foreground_window();
            if live_tok.is_some()
                && let Ok(mut guard) = self.last_foreground.lock()
            {
                *guard = live_tok;
            }
            let app_info = self.platform.window_focus.query_active_window_info();
            if let Some(app_name) = app_info.app_name.filter(|name| !name.trim().is_empty())
                && let Ok(mut guard) = self.last_foreground_app.lock()
            {
                *guard = Some(app_name);
            }
            live_tok.or_else(|| self.current_foreground_target())
        } else {
            self.current_foreground_target()
        };

        let cfg = self.snapshot_config();
        let effective_plain = self.resolve_effective_paste_plain(&cfg, false, false);
        match self.engine.load_write_batch(
            item_id,
            effective_plain,
            Some(self.cached_capabilities.os_kind()),
        ) {
            Ok(mut batch) => {
                attach_dual_channel_staged_image(
                    &mut batch,
                    cfg.dual_channel_image_paste,
                    effective_plain,
                    &self.data_dir.join("paste_staging"),
                );
                if let Err(err) = self.write_clipboard_batch_checked(&batch) {
                    tracing::warn!(
                        error = %err,
                        item_id = item_id.0,
                        "sequential queue clipboard write failed"
                    );
                } else {
                    let active_app = self.last_foreground_app_name();
                    let _ =
                        self.engine
                            .record_paste_usage(item_id, active_app, cfg.move_to_top_on_use);
                    self.emit_paste_or_copy_sound_cue(&cfg, false);
                    let should_auto_paste = cfg.paste_mode == PasteActionMode::AutoPaste
                        && self.capabilities().auto_paste;
                    if should_auto_paste {
                        if let Some(ipc) = self.worker_ipc.as_ref() {
                            ipc.auto_paste(token, "sequential-queue-paste");
                        } else {
                            self.paste_executor.enqueue_verify_and_paste(
                                Arc::clone(&self.platform),
                                token,
                                "sequential-queue-paste",
                                Arc::clone(&self.pending_toast),
                                self.ui_tx.clone(),
                                Arc::clone(&self.ui_wakeup),
                            );
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    item_id = item_id.0,
                    "sequential queue clip load failed"
                );
            }
        }

        if let Some(total) = completed_total {
            self.push_toast(crate::t!("queue.completed_toast", total = total).into_owned());
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        outcome
    }
}
