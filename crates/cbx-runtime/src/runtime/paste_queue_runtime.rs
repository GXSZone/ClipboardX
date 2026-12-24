//! Runtime orchestration for the sequential paste queue: batch loading from multi-select,
//! continuous copy-capture enqueueing, deletion synchronization, and step-by-step verified paste.

use cbx_domain::{
    ClipItemId, ClipboardWriteBatch, ClipboardXError, PasteActionMode, PlatformError,
};
use cbx_shell_fsm::{PasteQueueSnapshot, QueueAdvanceOutcome};

use super::paste_executor::attach_dual_channel_staged_image;
use super::{AppRuntime, UiEvent};

impl AppRuntime {
    /// Returns a point-in-time snapshot of the sequential paste queue for history chrome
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
            let hotkey = self.snapshot_config().portable.queue_paste_hotkey.clone();
            self.push_toast(
                cbx_config::t!("queue.enqueued_toast", total = total, hotkey = hotkey).into_owned(),
            );
            self.notify_ui(UiEvent::HistoryUpdated);
        }
        total
    }

    /// Toggles continuous copy-capture enqueue mode, updating local state and showing success
    /// feedback only after the authoritative capture host acknowledges the change.
    pub fn toggle_sequential_queue_recording(&self) -> bool {
        self.toggle_sequential_queue_recording_with(|enabled| {
            self.host.set_paste_queue_recording(enabled)
        })
    }

    pub fn toggle_sequential_queue_recording_with(
        &self,
        sync_host: impl FnOnce(bool) -> Result<(), PlatformError>,
    ) -> bool {
        let current = self.paste_queue_snapshot().capture_recording;
        let target = !current;
        if let Err(err) = sync_host(target) {
            tracing::warn!(
                error = %err,
                target,
                "failed to synchronize sequential paste queue recording state with host"
            );
            self.push_toast(
                cbx_config::t!("queue.recording_failed_toast", error = err.to_string())
                    .into_owned(),
            );
            self.notify_ui(UiEvent::HistoryUpdated);
            return current;
        }
        let next = self
            .paste_queue
            .lock()
            .map(|mut q| q.set_capture_recording(target))
            .unwrap_or(target);
        if next {
            let hotkey = self.snapshot_config().portable.queue_paste_hotkey.clone();
            self.push_toast(
                cbx_config::t!("queue.recording_on_toast", hotkey = hotkey).into_owned(),
            );
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        next
    }

    /// Appends a clip captured by the resident thin daemon while sequential queue recording is
    /// active in dual-process mode.
    pub fn enqueue_captured_clip_for_queue(&self, id: ClipItemId) -> bool {
        let added = self
            .paste_queue
            .lock()
            .map(|mut q| q.on_captured_clip(id))
            .unwrap_or(false);
        if added {
            self.notify_ui(UiEvent::HistoryUpdated);
        }
        added
    }

    /// Clears all items and disarms continuous recording on the sequential paste queue.
    /// When continuous recording is active, waits for authoritative host confirmation before
    /// clearing local queue state so UI and daemon never diverge on IPC failure.
    pub fn clear_sequential_paste_queue(&self) {
        let _ =
            self.clear_sequential_paste_queue_with(|| self.host.set_paste_queue_recording(false));
    }

    pub fn clear_sequential_paste_queue_with(
        &self,
        stop_recording: impl FnOnce() -> Result<(), PlatformError>,
    ) -> bool {
        let snap = self.paste_queue_snapshot();
        if snap.capture_recording
            && let Err(err) = stop_recording()
        {
            tracing::warn!(
                error = %err,
                "failed to stop daemon paste queue recording while clearing queue"
            );
            self.push_toast(
                cbx_config::t!("queue.clear_failed_toast", error = err.to_string()).into_owned(),
            );
            self.notify_ui(UiEvent::HistoryUpdated);
            return false;
        }
        let was_active = self
            .paste_queue
            .lock()
            .map(|mut q| {
                let active = q.snapshot().is_active();
                q.clear();
                active
            })
            .unwrap_or(snap.is_active());
        self.host.notify_paste_queue_changed(0);
        if was_active {
            self.push_toast(cbx_config::t!("queue.cleared_toast").into_owned());
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        true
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

    /// Only a confirmed deletion removes an item. Visible rows may be filtered or truncated.
    pub fn reconcile_paste_queue(&self) {
        let ids = {
            let Ok(queue) = self.paste_queue.lock() else {
                return;
            };
            if queue.items().is_empty() {
                return;
            }
            queue.items().iter().copied().collect()
        };
        let Ok(missing) = self.engine.missing_clip_ids(ids) else {
            tracing::warn!("could not verify paste queue membership");
            return;
        };
        if !missing.is_empty()
            && self
                .paste_queue
                .lock()
                .is_ok_and(|mut q| q.retain_items(|id| !missing.contains(&id)))
        {
            self.notify_ui(UiEvent::HistoryUpdated);
        }
    }

    /// Commit progress only after both clipboard write and (when auto-paste is enabled) target
    /// paste delivery succeed, keeping the queue head intact for retry on any failure.
    pub fn advance_sequential_paste_queue(&self) -> Result<QueueAdvanceOutcome, ClipboardXError> {
        self.advance_sequential_paste_queue_with_ops(
            |batch| self.write_clipboard_batch_checked(batch),
            |token| {
                self.host
                    .dispatch_auto_paste_sync(token, "sequential-queue-paste")
            },
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn advance_sequential_paste_queue_with(
        &self,
        write: impl FnOnce(&ClipboardWriteBatch) -> Result<(), PlatformError>,
    ) -> Result<QueueAdvanceOutcome, ClipboardXError> {
        self.advance_sequential_paste_queue_with_ops(write, |token| {
            self.host
                .dispatch_auto_paste_sync(token, "sequential-queue-paste")
        })
    }

    pub fn advance_sequential_paste_queue_with_ops(
        &self,
        write: impl FnOnce(&ClipboardWriteBatch) -> Result<(), PlatformError>,
        auto_paste: impl FnOnce(Option<cbx_domain::ForegroundWindowToken>) -> Result<(), PlatformError>,
    ) -> Result<QueueAdvanceOutcome, ClipboardXError> {
        let queue = || {
            self.paste_queue
                .lock()
                .map_err(|_| ClipboardXError::validation("paste queue unavailable"))
        };
        // The UI owns the consumer. Capture may append or compact consumed slots during I/O.
        let Some(item_id) = queue()?.peek() else {
            let hotkey = self.snapshot_config().portable.queue_paste_hotkey.clone();
            self.push_toast(cbx_config::t!("queue.empty_hint_toast", hotkey = hotkey).into_owned());
            self.notify_ui(UiEvent::HistoryUpdated);
            return Ok(QueueAdvanceOutcome::Empty);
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
        self.engine
            .load_write_batch(
                item_id,
                effective_plain,
                Some(self.cached_capabilities.os_kind()),
            )
            .and_then(|mut batch| {
                attach_dual_channel_staged_image(
                    &mut batch,
                    cfg.portable.dual_channel_image_paste,
                    effective_plain,
                    &self.paths.data_dir.join("paste_staging"),
                );
                write(&batch).map_err(ClipboardXError::from)
            })
            .inspect_err(|err| {
                tracing::warn!(
                    error = %err,
                    item_id = item_id.0,
                    "sequential queue clipboard preparation failed"
                );
                self.push_toast(cbx_config::t!("queue.failed_toast").into_owned());
            })?;

        if cfg.portable.paste_mode == PasteActionMode::AutoPaste && self.capabilities().auto_paste {
            auto_paste(token).inspect_err(|err| {
                tracing::warn!(
                    error = %err,
                    item_id = item_id.0,
                    "sequential queue auto-paste failed; keeping current slot"
                );
                self.push_toast(
                    cbx_config::t!("queue.auto_paste_failed_toast", error = err.to_string())
                        .into_owned(),
                );
                self.notify_ui(UiEvent::HistoryUpdated);
            })?;
        }

        let outcome = {
            let mut q = queue()?;
            if q.peek() != Some(item_id) {
                tracing::debug!(
                    expected_item_id = item_id.0,
                    "sequential queue head changed before commit"
                );
                return Err(ClipboardXError::validation("paste queue head changed"));
            }
            q.advance()
        };
        let _ = self.engine.record_paste_usage(
            item_id,
            self.last_foreground_app_name(),
            cfg.portable.move_to_top_on_use,
        );
        self.emit_paste_or_copy_sound_cue(&cfg, false);
        if let QueueAdvanceOutcome::Completed {
            completed_total, ..
        } = outcome
        {
            self.push_toast(
                cbx_config::t!("queue.completed_toast", total = completed_total).into_owned(),
            );
        }
        self.notify_ui(UiEvent::HistoryUpdated);
        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{IsolatedTestDir, acquire_headless_ui_test_lock, ingest_text};

    fn with_queue(test: impl FnOnce(&AppRuntime)) -> Result<(), ClipboardXError> {
        let _guard = acquire_headless_ui_test_lock();
        let dir = IsolatedTestDir::new("paste_queue");
        let rt = AppRuntime::new_for_headless_ui_test(dir.path())?;
        rt.update_config(|c| c.portable.paste_mode = PasteActionMode::CopyOnly);
        test(&rt);
        rt.shutdown_gracefully();
        rt.engine.shutdown();
        Ok(())
    }

    #[test]
    fn filtered_and_deleted_clips_have_distinct_queue_membership() -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            ingest_text(rt, "alpha", "Editor", 1_700_000_101_000);
            ingest_text(rt, "beta", "Editor", 1_700_000_102_000);
            let rows = rt.render_snapshot();
            let keep = rows.clips[0].id;
            let delete = rows.clips[1].id;
            rt.enqueue_sequential_paste(vec![delete, keep, delete]);
            assert!(rt.engine.set_search_query("unmatched").is_ok());
            assert!(rt.engine.delete_item(delete).is_ok());
            assert!(rt.render_snapshot().clips.is_empty());
            rt.reconcile_paste_queue();
            let remaining = rt.paste_queue.lock().map(|q| q.items().to_vec()).ok();
            assert_eq!(remaining, Some(vec![keep]));
        })
    }

    #[test]
    fn unavailable_engine_does_not_imply_deleted_items() -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            rt.enqueue_sequential_paste(vec![ClipItemId(10), ClipItemId(20)]);
            rt.engine.shutdown();
            rt.reconcile_paste_queue();
            assert_eq!(rt.paste_queue_snapshot().badge_fraction(), (1, 2));
        })
    }

    #[test]
    fn failed_load_leaves_last_queue_slot_for_retry() -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            rt.enqueue_sequential_paste(vec![ClipItemId(123)]);
            let result = rt.advance_sequential_paste_queue_with(|_| unreachable!());
            assert_eq!(rt.paste_queue_snapshot().badge_fraction(), (1, 1));
            assert!(matches!(
                result,
                Err(ClipboardXError::Storage(
                    cbx_domain::StorageError::NotFound(_)
                ))
            ));
        })
    }

    #[test]
    fn failed_write_preserves_queue_until_successful_retry() -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            ingest_text(rt, "alpha", "Editor", 1_700_000_101_000);
            let id = rt.render_snapshot().clips[0].id;
            rt.enqueue_sequential_paste(vec![id]);
            let failure =
                rt.advance_sequential_paste_queue_with(|_| Err(PlatformError::clipboard("busy")));
            assert_eq!(rt.paste_queue_snapshot().badge_fraction(), (1, 1));
            assert!(matches!(
                failure,
                Err(ClipboardXError::Platform(PlatformError::Clipboard(_)))
            ));
            assert_eq!(
                rt.take_pending_toast(),
                Some(cbx_config::t!("queue.failed_toast").into_owned())
            );
            let retry = rt.advance_sequential_paste_queue_with(|_| Ok(()));
            assert!(
                matches!(retry, Ok(QueueAdvanceOutcome::Completed { item_id, completed_total: 1 }) if item_id == id)
            );
        })
    }

    #[test]
    fn capture_during_write_can_compact_only_the_consumed_prefix() -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            ingest_text(rt, "alpha", "Editor", 1_700_000_101_000);
            let id = rt.render_snapshot().clips[0].id;
            let cap = cbx_shell_fsm::SequentialPasteQueue::MAX_QUEUE_ITEMS;
            rt.enqueue_sequential_paste(vec![id; cap]);
            rt.toggle_sequential_queue_recording();
            assert!(rt.advance_sequential_paste_queue_with(|_| Ok(())).is_ok());
            let next = ClipItemId(20);
            let result = rt.advance_sequential_paste_queue_with(|_| {
                assert!(
                    rt.paste_queue
                        .try_lock()
                        .is_ok_and(|mut q| q.on_captured_clip(next))
                );
                Ok(())
            });
            assert!(
                matches!(result, Ok(QueueAdvanceOutcome::Advanced { item_id, .. }) if item_id == id)
            );
            assert_eq!(rt.paste_queue_snapshot().badge_fraction(), (2, cap));
            assert!(
                rt.paste_queue
                    .lock()
                    .is_ok_and(|q| q.items().last() == Some(&next))
            );
        })
    }

    #[test]
    fn counterexample_recording_toggle_failure_keeps_previous_state_without_success_toast()
    -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            assert!(!rt.paste_queue_snapshot().capture_recording);
            let after = rt.toggle_sequential_queue_recording_with(|_| {
                Err(PlatformError::clipboard("broken pipe"))
            });
            assert!(!after);
            assert!(!rt.paste_queue_snapshot().capture_recording);
            let toast = rt.take_pending_toast().unwrap_or_default();
            assert!(
                toast.contains("broken pipe"),
                "expected error toast on recording IPC failure, got: {toast}"
            );
            assert_ne!(
                toast,
                cbx_config::t!(
                    "queue.recording_on_toast",
                    hotkey = rt.snapshot_config().portable.queue_paste_hotkey
                )
                .into_owned()
            );
        })
    }

    #[test]
    fn counterexample_empty_queue_hotkey_emits_workflow_guidance_toast()
    -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            let outcome = rt.advance_sequential_paste_queue_with_ops(
                |_| unreachable!("empty queue must not write clipboard"),
                |_| unreachable!("empty queue must not dispatch auto-paste"),
            );
            assert!(matches!(outcome, Ok(QueueAdvanceOutcome::Empty)));
            let hotkey = rt.snapshot_config().portable.queue_paste_hotkey.clone();
            let toast = rt.take_pending_toast().unwrap_or_default();
            assert!(
                toast.contains(&hotkey),
                "empty queue toast should guide user with active queue hotkey `{hotkey}`, got: {toast}"
            );
        })
    }

    #[test]
    fn counterexample_failed_auto_paste_preserves_queue_slot_and_skips_completed_toast()
    -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            rt.update_config(|c| c.portable.paste_mode = PasteActionMode::AutoPaste);
            ingest_text(rt, "queue-slot-one", "Editor", 1_700_000_201_000);
            let id = rt.render_snapshot().clips[0].id;
            rt.enqueue_sequential_paste(vec![id]);
            let _ = rt.take_pending_toast();

            if rt.capabilities().auto_paste {
                let err = rt.advance_sequential_paste_queue_with_ops(
                    |_| Ok(()),
                    |_| Err(PlatformError::input_simulation("pipe closed")),
                );
                assert!(err.is_err());
                assert_eq!(rt.paste_queue_snapshot().badge_fraction(), (1, 1));
                let toast = rt.take_pending_toast().unwrap_or_default();
                assert!(toast.contains("pipe closed"), "{toast}");
                assert_ne!(
                    toast,
                    cbx_config::t!("queue.completed_toast", total = 1).into_owned()
                );

                let ok = rt.advance_sequential_paste_queue_with_ops(|_| Ok(()), |_| Ok(()));
                assert!(matches!(
                    ok,
                    Ok(QueueAdvanceOutcome::Completed {
                        item_id,
                        completed_total: 1
                    }) if item_id == id
                ));
            }
        })
    }

    #[test]
    fn counterexample_clear_queue_preserves_state_when_stopping_host_recording_fails()
    -> Result<(), ClipboardXError> {
        with_queue(|rt| {
            ingest_text(rt, "recorded-slot", "Editor", 1_700_000_250_000);
            let id = rt.render_snapshot().clips[0].id;
            assert!(rt.toggle_sequential_queue_recording_with(|_| Ok(())));
            assert!(rt.enqueue_captured_clip_for_queue(id));
            let _ = rt.take_pending_toast();

            // Host fails to acknowledge stopping recording: local queue and recording flag must stay intact.
            let cleared = rt
                .clear_sequential_paste_queue_with(|| Err(PlatformError::clipboard("broken pipe")));
            assert!(!cleared);
            let snap = rt.paste_queue_snapshot();
            assert!(snap.capture_recording);
            assert_eq!(snap.badge_fraction(), (1, 1));
            let toast = rt.take_pending_toast().unwrap_or_default();
            assert!(toast.contains("broken pipe"), "{toast}");
            assert_ne!(toast, cbx_config::t!("queue.cleared_toast").into_owned());

            // Control: once host acknowledges stop, queue and recording clear cleanly.
            assert!(rt.clear_sequential_paste_queue_with(|| Ok(())));
            let snap_after = rt.paste_queue_snapshot();
            assert!(!snap_after.capture_recording);
            assert_eq!(snap_after.total, 0);
            assert_eq!(
                rt.take_pending_toast(),
                Some(cbx_config::t!("queue.cleared_toast").into_owned())
            );
        })
    }
}
