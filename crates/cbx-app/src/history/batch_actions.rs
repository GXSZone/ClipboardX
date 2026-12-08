//! Order-preserving multi-select batch operations (newline/space merge paste, bulk delete),
//! undoable single deletion and restoration, top-pin slot reordering, and text-cleaning paste.

use std::time::Instant;

use cbx_engine::apply_text_transform;
use cbx_model::{ClipItemId, ClipKind, ClipboardPayload, PinMoveDirection, TextTransformKind};
use cbx_ui_primitives::{ThemePalette, spx, was_blind_drag_consumed};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, ClickEvent, Context, FontWeight, MouseButton, Window, div, px};

use crate::history::drag_paste::merge_clip_texts;
use crate::history::preview::{extract_file_paths_from_item, format_file_paths_for_copy};
use crate::history::undo::{UNDO_MAX_BLOB_BYTES, UndoBatch};
use crate::platform_bridge::{primary_shortcut_modifier_label, ui_weight_bold};

use super::{HistoryPanel, PanelRequest, RowEntry};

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
        self.runtime.notify_clip_deleted_for_queue(id);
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
                self.runtime.notify_clip_deleted_for_queue(id);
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
        kind: TextTransformKind,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = match self.runtime.engine.load_paste_payload(id, true) {
            Ok(ClipboardPayload::Text { plain }) => plain,
            _ => match self.runtime.engine.load_cold_clip(id) {
                Ok(item) => item.full_text,
                Err(_) => return,
            },
        };
        let transformed = apply_text_transform(&raw, kind);
        self.runtime.execute_raw_text_paste(transformed);
        cx.notify();
        (self.on_request)(PanelRequest::AfterPaste);
    }

    /// Renders the floating zero-border multi-select batch action card (`w=186 r=14 p=[11,12] gap=7`)
    /// whenever two or more history items are selected.
    pub(super) fn render_multi_select_floating_overlay(
        &self,
        slim_visual: bool,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.multi_selection.is_bar_active() {
            return None;
        }
        let count = self.multi_selection.len();
        let zh = crate::i18n::current_locale()
            .to_ascii_lowercase()
            .starts_with("zh");
        let title_str = if zh {
            "多选批量操作"
        } else {
            "Batch Actions"
        };
        let nl_label = if zh {
            "换行合并粘贴".to_owned()
        } else {
            crate::t!("multi_select.merge_newline_short").to_string()
        };
        let sp_label = if zh {
            "空格合并粘贴".to_owned()
        } else {
            crate::t!("multi_select.merge_space_short").to_string()
        };

        let mut card = div()
            .id("multi-select-floating-card")
            .occlude()
            .absolute()
            .bottom(px(spx(ui_scale, 32.0)))
            .w(px(spx(ui_scale, 186.0)))
            .rounded(px(spx(ui_scale, 14.0)))
            .bg(palette.bg_window)
            .shadow(palette.modal_menu_shadows())
            .py(px(spx(ui_scale, 11.0)))
            .px(px(spx(ui_scale, 12.0)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 7.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        card = if slim_visual {
            card.right(px(spx(ui_scale, 12.0)))
        } else {
            card.left(px(spx(ui_scale, 64.0)))
        };

        Some(
            card.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(ui_scale, 4.0)))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 10.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_primary)
                            .child(title_str),
                    )
                    .child(
                        div()
                            .px(px(spx(ui_scale, 6.0)))
                            .py(px(spx(ui_scale, 1.5)))
                            .rounded(px(spx(ui_scale, 5.0)))
                            .bg(palette.accent_blue_soft)
                            .text_size(px(spx(ui_scale, 8.5)))
                            .line_height(px(spx(ui_scale, 11.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_blue)
                            .child(
                                crate::t!("multi_select.selected_count", count = count).to_string(),
                            ),
                    ),
            )
            .child(multi_select_action_btn(
                "multi-merge-newline-btn",
                nl_label,
                palette.accent_blue,
                palette.accent_on_primary,
                ui_weight_bold(),
                ui_scale,
                cx.listener(|this, _, _, cx| {
                    if !was_blind_drag_consumed() {
                        this.execute_multi_merge_paste("\n", cx);
                    }
                }),
            ))
            .child(multi_select_action_btn(
                "multi-merge-space-btn",
                sp_label,
                palette.bg_surface,
                palette.text_primary,
                FontWeight::MEDIUM,
                ui_scale,
                cx.listener(|this, _, _, cx| {
                    if !was_blind_drag_consumed() {
                        this.execute_multi_merge_paste(" ", cx);
                    }
                }),
            ))
            .child(multi_select_action_btn(
                "multi-enqueue-sequential-btn",
                crate::t!("multi_select.enqueue_sequential").to_string(),
                palette.accent_blue_soft,
                palette.accent_blue,
                ui_weight_bold(),
                ui_scale,
                cx.listener(|this, _, _, cx| {
                    if !was_blind_drag_consumed() {
                        let ids = this.multi_selection.ordered_ids().to_vec();
                        this.multi_selection.clear();
                        if this.runtime.enqueue_sequential_paste(ids) > 0 {
                            cx.notify();
                            (this.on_request)(PanelRequest::HideWindow);
                        }
                    }
                }),
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(
                        div()
                            .id("multi-batch-delete-btn")
                            .cursor_pointer()
                            .flex_1()
                            .h(px(spx(ui_scale, 25.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.accent_red_soft)
                            .hover(|s| s.opacity(0.88))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.accent_red)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    this.delete_multi_selected_with_undo(cx);
                                }
                            }))
                            .child(crate::t!("multi_select.batch_delete").to_string()),
                    )
                    .child(
                        div()
                            .id("multi-cancel-btn")
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 25.0)))
                            .px(px(spx(ui_scale, 8.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.bg_surface)
                            .hover(|s| s.bg(palette.bg_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.multi_selection.clear();
                                cx.notify();
                            }))
                            .child(crate::t!("multi_select.cancel").to_string()),
                    ),
            )
            .into_any_element(),
        )
    }
}

fn multi_select_action_btn(
    id: &'static str,
    label: String,
    bg: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    weight: FontWeight,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .w_full()
        .h(px(spx(ui_scale, 26.0)))
        .rounded(px(spx(ui_scale, 8.0)))
        .bg(bg)
        .hover(|s| s.opacity(0.88))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, 10.0)))
        .line_height(px(spx(ui_scale, 14.0)))
        .font_weight(weight)
        .text_color(fg)
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_transforms_handle_cleaning_extensions_and_developer_naming() {
        let sample = "  Hello\t  World \r\n\n  Rust 2024  ";
        assert_eq!(
            apply_text_transform(sample, TextTransformKind::Trim),
            "Hello\t  World \r\n\n  Rust 2024"
        );
        assert_eq!(
            apply_text_transform(sample, TextTransformKind::SingleLine),
            "Hello World Rust 2024"
        );
        assert_eq!(
            apply_text_transform("AbC 剪贴板", TextTransformKind::Lowercase),
            "abc 剪贴板"
        );
        assert_eq!(
            apply_text_transform("AbC 剪贴板", TextTransformKind::Uppercase),
            "ABC 剪贴板"
        );
        assert_eq!(
            apply_text_transform("b\na\nb\n", TextTransformKind::DeduplicateSortLines),
            "a\nb"
        );
        assert_eq!(
            apply_text_transform("parseHTTPResponse", TextTransformKind::SnakeCase),
            "parse_http_response"
        );
    }
}
