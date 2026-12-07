//! Order-preserving multi-select batch operations (newline/space merge paste, bulk delete),
//! undoable single deletion and restoration, top-pin slot reordering, and text-cleaning paste.

use std::time::Instant;

use cbx_model::{ClipItemId, ClipKind, ClipboardPayload, PinMoveDirection};
use gpui_kit::Context;

use crate::history::drag_paste::merge_clip_texts;
use crate::history::preview::{extract_file_paths_from_item, format_file_paths_for_copy};
use crate::history::undo::{UNDO_MAX_BLOB_BYTES, UndoBatch};
use crate::platform_bridge::primary_shortcut_modifier_label;

use super::{HistoryPanel, PanelRequest, RowEntry, TextCleanTransform};

/// Pure zero-dependency text cleaning transforms for the right-click "Clean & Paste" action.
pub(crate) fn apply_text_clean_transform(input: &str, mode: TextCleanTransform) -> String {
    match mode {
        TextCleanTransform::Trim => input.trim().to_owned(),
        TextCleanTransform::SingleLine => input.split_whitespace().collect::<Vec<_>>().join(" "),
        TextCleanTransform::Lowercase => input.to_lowercase(),
        TextCleanTransform::Uppercase => input.to_uppercase(),
    }
}

impl HistoryPanel {
    /// Concatenates the plain-text representation of all multi-selected clips in selection order,
    /// pastes the merged string, and clears the multi-selection state.
    pub(super) fn execute_multi_merge_paste(
        &mut self,
        separator: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let ids: Vec<ClipItemId> = self.multi_selection.ordered_ids().to_vec();
        if ids.is_empty() {
            return;
        }
        let mut parts = Vec::with_capacity(ids.len());
        for id in ids {
            let Ok(item) = self.runtime.engine.load_cold_clip(id) else {
                continue;
            };
            let text = match item.summary.kind {
                ClipKind::Text | ClipKind::RichText => {
                    match self.runtime.engine.load_paste_payload(id, true) {
                        Ok(ClipboardPayload::Text { plain }) => plain,
                        _ => item.full_text,
                    }
                }
                ClipKind::Files => {
                    let paths = extract_file_paths_from_item(&item);
                    format_file_paths_for_copy(&paths)
                }
                ClipKind::Image => item.summary.ocr_text.trim().to_owned(),
            };
            if !text.is_empty() {
                parts.push(text);
            }
        }
        let merged = merge_clip_texts(&parts, separator);
        self.multi_selection.clear();
        if merged.is_empty() {
            self.show_toast(crate::t!("toast.merge_paste_empty").to_string(), cx);
            return;
        }
        self.runtime.execute_raw_text_paste(merged);
        cx.notify();
        (self.on_request)(PanelRequest::AfterPaste);
    }

    pub(super) fn toggle_pin_selected(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(idx) = self.active_index
            && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
        {
            if let Err(err) = self.runtime.engine.toggle_favorite(summary.id) {
                tracing::warn!(error = %err, "toggle favorite failed");
            } else {
                self.refresh_items(cx);
            }
        }
    }

    pub(super) fn toggle_top_pin_and_follow(
        &mut self,
        id: ClipItemId,
        is_top_pinned: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if is_top_pinned {
            let _ = self.runtime.engine.unpin_item(id);
        } else {
            let _ = self.runtime.engine.pin_item(id);
        }
        self.item_cache.remove(&id);
        self.refresh_items(cx);
        self.select_clip_by_id(id, cx);
    }

    pub(super) fn move_pinned_and_follow(
        &mut self,
        id: ClipItemId,
        direction: PinMoveDirection,
        cx: &mut Context<'_, Self>,
    ) {
        if self.runtime.engine.move_pinned_item(id, direction).is_ok() {
            self.item_cache.clear();
            self.refresh_items(cx);
            self.select_clip_by_id(id, cx);
        }
    }

    /// Deletes a single clip item after capturing a lossless in-memory undo snapshot (`<= 30s` TTL)
    /// and displays a bottom Toast banner with an interactive Undo button.
    pub(super) fn delete_clip_with_undo(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        let snapshot = self
            .runtime
            .engine
            .capture_undo_snapshot(id, UNDO_MAX_BLOB_BYTES)
            .ok();
        if let Err(err) = self.runtime.engine.delete_item(id) {
            tracing::warn!(error = %err, "delete clip item failed");
            return;
        }
        self.item_cache.remove(&id);
        if let Some(snap) = snapshot {
            let now = Instant::now();
            self.undo_stack
                .push_at(UndoBatch::new(vec![snap], now), now);
            let modifier = primary_shortcut_modifier_label();
            self.show_undo_toast(
                crate::t!("toast.deleted_undo_single", modifier = modifier).to_string(),
                cx,
            );
        }
        self.refresh_items(cx);
    }

    /// Deletes all multi-selected clips as a single atomic undo batch and clears multi-selection.
    pub(super) fn delete_multi_selected_with_undo(&mut self, cx: &mut Context<'_, Self>) {
        let ids: Vec<ClipItemId> = self.multi_selection.ordered_ids().to_vec();
        if ids.is_empty() {
            return;
        }
        let mut snapshots = Vec::with_capacity(ids.len());
        let mut deleted_count = 0usize;
        for id in ids {
            let snap = self
                .runtime
                .engine
                .capture_undo_snapshot(id, UNDO_MAX_BLOB_BYTES)
                .ok();
            if self.runtime.engine.delete_item(id).is_ok() {
                deleted_count += 1;
                self.item_cache.remove(&id);
                if let Some(s) = snap {
                    snapshots.push(s);
                }
            }
        }
        self.multi_selection.clear();
        if !snapshots.is_empty() {
            let now = Instant::now();
            self.undo_stack.push_at(UndoBatch::new(snapshots, now), now);
            let modifier = primary_shortcut_modifier_label();
            let msg = if deleted_count == 1 {
                crate::t!("toast.deleted_undo_single", modifier = modifier).to_string()
            } else {
                crate::t!(
                    "toast.deleted_undo_batch",
                    count = deleted_count,
                    modifier = modifier
                )
                .to_string()
            };
            self.show_undo_toast(msg, cx);
        }
        self.refresh_items(cx);
    }

    /// Restores the most recent non-expired deletion batch from the in-memory undo stack,
    /// refreshes the history list, and selects the restored entry.
    pub(super) fn undo_last_delete(&mut self, cx: &mut Context<'_, Self>) {
        let now = Instant::now();
        let Some(batch) = self.undo_stack.pop_valid_at(now) else {
            self.toast_banner = None;
            cx.notify();
            return;
        };
        let mut restored_first: Option<ClipItemId> = None;
        let mut restored_count = 0usize;
        for snap in batch.items.iter().rev() {
            match self.runtime.engine.restore_deleted_item(snap.clone()) {
                Ok(id_opt) => {
                    restored_count += 1;
                    if restored_first.is_none() {
                        restored_first = id_opt;
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "restore deleted clip item failed");
                }
            }
        }
        self.item_cache.clear();
        self.toast_banner = None;
        self.refresh_items(cx);
        if let Some(restored_id) = restored_first {
            self.select_clip_by_id(restored_id, cx);
        }
        if restored_count > 0 {
            let msg = if restored_count == 1 {
                crate::t!("toast.undo_restored_single").to_string()
            } else {
                crate::t!("toast.undo_restored_batch", count = restored_count).to_string()
            };
            self.show_toast(msg, cx);
        }
    }

    pub(super) fn delete_selected(&mut self, cx: &mut Context<'_, Self>) {
        if self.multi_selection.is_bar_active() {
            self.delete_multi_selected_with_undo(cx);
            return;
        }
        let Some(idx) = self.active_index else {
            return;
        };
        match self.rows.get(idx).cloned() {
            Some(RowEntry::Clip(summary)) => {
                self.delete_clip_with_undo(summary.id, cx);
            }
            Some(RowEntry::Vault(entry))
                if self.runtime.engine.delete_vault_entry(entry.id).is_ok() =>
            {
                if self
                    .revealed_vault_secret
                    .as_ref()
                    .is_some_and(|(vid, _)| *vid == entry.id)
                {
                    self.revealed_vault_secret = None;
                }
                self.refresh_items(cx);
            }
            _ => {}
        }
    }

    pub(super) fn copy_file_paths_for_clip(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        let Ok(item) = self.runtime.engine.load_cold_clip(id) else {
            return;
        };
        let paths = extract_file_paths_from_item(&item);
        let joined = format_file_paths_for_copy(&paths);
        if joined.is_empty() {
            return;
        }
        let payload = ClipboardPayload::Text { plain: joined };
        if let Err(err) = self.runtime.platform.write_clipboard(&payload) {
            tracing::warn!(error = %err, "copy file paths to clipboard failed");
            return;
        }
        self.show_toast(crate::t!("toast.copied_file_paths").to_string(), cx);
    }

    pub(super) fn clean_paste_text_clip(
        &mut self,
        id: ClipItemId,
        mode: TextCleanTransform,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = match self.runtime.engine.load_paste_payload(id, true) {
            Ok(ClipboardPayload::Text { plain }) => plain,
            _ => match self.runtime.engine.load_cold_clip(id) {
                Ok(item) => item.full_text,
                Err(_) => return,
            },
        };
        let cleaned = apply_text_clean_transform(&raw, mode);
        self.runtime.execute_raw_text_paste(cleaned);
        cx.notify();
        (self.on_request)(PanelRequest::AfterPaste);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_clean_transforms_handle_whitespace_lines_and_casing() {
        let sample = "  Hello\t  World \r\n\n  Rust 2024  ";
        assert_eq!(
            apply_text_clean_transform(sample, TextCleanTransform::Trim),
            "Hello\t  World \r\n\n  Rust 2024"
        );
        assert_eq!(
            apply_text_clean_transform(sample, TextCleanTransform::SingleLine),
            "Hello World Rust 2024"
        );
        assert_eq!(
            apply_text_clean_transform("AbC 剪贴板", TextCleanTransform::Lowercase),
            "abc 剪贴板"
        );
        assert_eq!(
            apply_text_clean_transform("AbC 剪贴板", TextCleanTransform::Uppercase),
            "ABC 剪贴板"
        );
    }
}
