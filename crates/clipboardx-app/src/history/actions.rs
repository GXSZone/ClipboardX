use std::time::Instant;

use clipboardx_model::{
    ClipItemId, ClipKind, ClipboardPayload, FilterTab, GroupId, HotkeyKeyDecision, LayoutSpec,
    PinMoveDirection, PlatformBridge,
};
use clipboardx_platform::AutofillAction;
use gpui_kit::assets::IconName;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Focusable, FontWeight, KeyDownEvent, MouseButton, SharedString,
    Window, div, px,
};
use rust_i18n::t;

use crate::history::preview::{extract_file_paths_from_item, format_file_paths_for_copy};
use crate::history::undo::{UNDO_MAX_BLOB_BYTES, UndoBatch};
use crate::icons::{AppIcon, app_icon, handle_hotkey_key_down, kit_icon};
use crate::shell::policy::primary_shortcut_modifier_label;
use crate::theme::{GlassTokens, ThemePalette, ui_weight_bold};

use super::{
    ContextMenuAction, ContextMenuEntry, ContextMenuItem, ContextMenuLayout, ContextMenuTone,
    HistoryPanel, INITIAL_FETCH_LIMIT, PanelRequest, RowEntry, SEARCH_DEBOUNCE_MS,
    TextCleanTransform,
};

pub(super) const CONTEXT_MENU_WIDTH: f32 = 184.0;
pub(super) const CONTEXT_MENU_MARGIN: f32 = 8.0;
pub(super) const CONTEXT_MENU_PAD_Y: f32 = 6.0;
pub(super) const CONTEXT_MENU_ITEM_H: f32 = 26.0;
pub(super) const CONTEXT_MENU_CLEAN_BAR_H: f32 = 54.0;
pub(super) const CONTEXT_MENU_ITEM_GAP: f32 = 2.0;

/// Returns the search debounce delay in milliseconds:
/// `0ms` for clearing the search query (immediate reset), `60ms` for non-empty typing.
pub(crate) fn search_debounce_delay_ms(query: &str) -> u64 {
    if query.is_empty() {
        0
    } else {
        SEARCH_DEBOUNCE_MS
    }
}

/// Decides whether `Ctrl/Cmd+Z` should trigger deleted-clip undo rather than native text-input undo:
/// - Never intercepts while an inline subform (alias/group/content/vault editor) is active.
/// - Never intercepts while the user is actively typing a non-empty search query in the search box.
/// - Triggers undo when a valid non-expired undo batch exists and the search box is either unfocused or empty.
pub(crate) fn should_handle_undo_shortcut(
    in_subform: bool,
    search_focused: bool,
    search_empty: bool,
    has_pending_undo: bool,
) -> bool {
    !in_subform && has_pending_undo && (!search_focused || search_empty)
}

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
    pub(super) fn begin_alias_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_note_and_group_editor(true, window, cx);
    }

    pub(super) fn begin_group_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_note_and_group_editor(false, window, cx);
    }

    /// Opens the unified note and group editor for the currently selected clip item.
    pub(super) fn open_note_and_group_editor(
        &mut self,
        focus_alias: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.is_slim {
            self.toggle_compact(window, cx);
        }
        let Some(item) = &self.selected_item else {
            return;
        };
        self.group_popover_open = false;
        self.content_editing_id = None;
        self.alias_editing_id = Some(item.summary.id);
        self.group_editing_id = Some(item.summary.id);
        self.alias_input.update(cx, |s, cx| {
            s.set_value(item.summary.alias.clone(), window, cx)
        });
        self.group_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        let focus = if focus_alias {
            self.alias_input.read(cx).focus_handle(cx)
        } else {
            self.group_input.read(cx).focus_handle(cx)
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn close_note_and_group_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.focus_panel_host(window, cx);
        cx.notify();
    }

    pub(super) fn commit_alias_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(id) = self.alias_editing_id.or(self.group_editing_id) else {
            return;
        };
        let text = self.alias_input.read(cx).value().to_string();
        if let Err(err) = self.runtime.service.update_alias(id, &text) {
            tracing::warn!(error = %err, "update alias failed");
        }
        let pending_group = self.group_input.read(cx).value().trim().to_owned();
        if !pending_group.is_empty()
            && let Ok(gid) = self.runtime.service.create_group(&pending_group)
        {
            let _ = self.runtime.service.assign_group(id, Some(gid));
        }
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.focus_panel_host(window, cx);
        self.refresh_items(cx);
    }

    /// Opens the inline multi-line editor for editable text clip items.
    pub(super) fn begin_content_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_slim {
            self.toggle_compact(window, cx);
        }
        let Some(item) = &self.selected_item else {
            return;
        };
        if !matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText) {
            self.open_note_and_group_editor(true, window, cx);
            return;
        }
        self.group_popover_open = false;
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.content_editing_id = Some(item.summary.id);
        let initial = item.full_text.clone();
        self.content_input
            .update(cx, |s, cx| s.set_value(initial, window, cx));
        let focus = self.content_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(super) fn format_content_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = self.content_input.read(cx).value().to_string();
        let next = serde_json::from_str::<serde_json::Value>(raw.trim())
            .and_then(|v| serde_json::to_string_pretty(&v))
            .unwrap_or_else(|_| raw.replace("\r\n", "\n"));
        self.content_input
            .update(cx, |s, cx| s.set_value(next, window, cx));
        cx.notify();
    }

    pub(super) fn trim_content_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let trimmed = self.content_input.read(cx).value().trim().to_owned();
        self.content_input
            .update(cx, |s, cx| s.set_value(trimmed, window, cx));
        cx.notify();
    }

    /// Saves the edited text content either in place or as a new entry, optionally pasting immediately.
    pub(super) fn save_content_edit(
        &mut self,
        as_new: bool,
        paste_after: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(source_id) = self.content_editing_id.take() else {
            return;
        };
        let next_text = self.content_input.read(cx).value().to_string();
        if next_text.trim().is_empty() {
            self.close_content_editor(window, cx);
            return;
        }

        let target_id = if as_new {
            let (alias, gid) = self
                .selected_item
                .as_ref()
                .map(|it| (it.summary.alias.clone(), it.summary.group_id))
                .unwrap_or_default();
            self.runtime
                .service
                .create_text_item(&next_text, &alias, gid)
        } else {
            self.runtime.service.update_item_text(source_id, &next_text)
        };

        self.focus_panel_host(window, cx);
        self.item_cache.clear();
        self.refresh_items(cx);

        if let Ok(saved_id) = target_id
            && paste_after
        {
            let _ = self.runtime.execute_paste(saved_id, false, false);
            (self.on_request)(PanelRequest::AfterPaste);
        }
    }

    pub(super) fn close_content_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.content_editing_id = None;
        self.focus_panel_host(window, cx);
        cx.notify();
    }

    pub(super) fn toggle_pin_selected(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(idx) = self.active_index
            && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
        {
            if let Err(err) = self.runtime.service.toggle_pin(summary.id) {
                tracing::warn!(error = %err, "toggle pin failed");
            } else {
                self.refresh_items(cx);
            }
        }
    }

    /// Deletes a single clip item after capturing a lossless in-memory undo snapshot (`<= 30s` TTL)
    /// and displays a bottom Toast banner with an interactive Undo button.
    pub(super) fn delete_clip_with_undo(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        let snapshot = self
            .runtime
            .service
            .capture_item_for_undo(id, UNDO_MAX_BLOB_BYTES)
            .ok();
        if let Err(err) = self.runtime.service.delete_item(id) {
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
                t!("toast.deleted_undo_single", modifier = modifier).to_string(),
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
                .service
                .capture_item_for_undo(id, UNDO_MAX_BLOB_BYTES)
                .ok();
            if self.runtime.service.delete_item(id).is_ok() {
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
                t!("toast.deleted_undo_single", modifier = modifier).to_string()
            } else {
                t!(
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
            match self.runtime.service.restore_deleted_item(snap) {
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
                t!("toast.undo_restored_single").to_string()
            } else {
                t!("toast.undo_restored_batch", count = restored_count).to_string()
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
            Some(RowEntry::Vault(entry)) if self.runtime.vault.delete_entry(entry.id).is_ok() => {
                self.refresh_items(cx);
            }
            _ => {}
        }
    }

    pub(super) fn copy_file_paths_for_clip(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        let Ok(item) = self.runtime.service.get_item(id) else {
            return;
        };
        let paths = extract_file_paths_from_item(&item);
        let joined = format_file_paths_for_copy(&paths);
        if joined.is_empty() {
            return;
        }
        let payload = ClipboardPayload::Text { plain: joined };
        if let Err(err) = PlatformBridge::write_clipboard(self.runtime.platform.as_ref(), &payload)
        {
            tracing::warn!(error = %err, "copy file paths to clipboard failed");
            return;
        }
        self.show_toast(t!("toast.copied_file_paths").to_string(), cx);
    }

    pub(super) fn clean_paste_text_clip(
        &mut self,
        id: ClipItemId,
        mode: TextCleanTransform,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = match self.runtime.service.load_payload_for_paste(id, true) {
            Ok(ClipboardPayload::Text { plain }) => plain,
            _ => match self.runtime.service.get_item(id) {
                Ok(item) => item.full_text,
                Err(_) => return,
            },
        };
        let cleaned = apply_text_clean_transform(&raw, mode);
        self.runtime.execute_raw_text_paste(cleaned);
        cx.notify();
        (self.on_request)(PanelRequest::AfterPaste);
    }

    pub(super) fn assign_item_group(
        &mut self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(err) = self.runtime.service.assign_group(item_id, group_id) {
            tracing::warn!(error = %err, "assign group failed");
        }
        self.item_cache.remove(&item_id);
        self.refresh_items(cx);
    }

    pub(super) fn commit_group_create(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(item_id) = self.group_editing_id.or(self.alias_editing_id) else {
            return;
        };
        let name = self.group_input.read(cx).value().trim().to_owned();
        if !name.is_empty()
            && let Ok(gid) = self.runtime.service.create_group(&name)
        {
            self.group_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.assign_item_group(item_id, Some(gid), cx);
        }
    }

    pub(super) fn delete_custom_group(&mut self, gid: GroupId, cx: &mut Context<'_, Self>) {
        if self.runtime.service.delete_group(gid).is_ok() {
            if self.active_group == Some(gid) {
                self.active_group = None;
            }
            self.item_cache.clear();
            self.refresh_items(cx);
        }
    }

    pub(super) fn save_image_to_disk(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        let Ok(ClipboardPayload::Image { png_bytes, .. }) =
            self.runtime.service.load_payload_for_paste(id, false)
        else {
            return;
        };
        let default_dir = self.runtime.backup_dir();
        let suggested = format!("clipboardx-{}.png", id.0);
        let modal_guard = self.runtime.enter_modal_dialog();
        let rx = cx.prompt_for_new_path(&default_dir, Some(&suggested));
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            if let Ok(Ok(Some(path))) = rx.await {
                if let Err(err) = std::fs::write(&path, &png_bytes) {
                    tracing::warn!(error = %err, "save PNG image failed");
                    return;
                }
                let _ = this.update(cx, |panel, cx| {
                    panel.record_copied_feedback("top-img-save-chip".to_owned(), cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn is_subform_focused(&self, window: &Window, cx: &App) -> bool {
        if self.vault_ui.editor_open
            || self.alias_editing_id.is_some()
            || self.group_editing_id.is_some()
            || self.content_editing_id.is_some()
        {
            return true;
        }
        let pass_focus = self.vault_ui.passphrase_input.read(cx).focus_handle(cx);
        pass_focus.is_focused(window)
    }

    pub(super) fn has_active_ime_composition(&self, window: &mut Window, cx: &mut App) -> bool {
        for input in [&self.search_input, &self.alias_input, &self.group_input] {
            if input.update(cx, |s, cx| {
                gpui_kit::EntityInputHandler::marked_text_range(s, window, cx).is_some()
            }) {
                return true;
            }
        }
        if self.content_editing_id.is_some()
            && self.content_input.update(cx, |s, cx| {
                gpui_kit::EntityInputHandler::marked_text_range(s, window, cx).is_some()
            })
        {
            return true;
        }
        self.vault_ui.has_ime_composition(window, cx)
    }

    pub(super) fn handle_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.has_active_ime_composition(window, cx) {
            return;
        }

        let key = ev.keystroke.key.as_str();
        let mods = ev.keystroke.modifiers;
        let secondary = mods.secondary(cx);

        match handle_hotkey_key_down(key) {
            HotkeyKeyDecision::SwallowRepeat => {
                cx.stop_propagation();
                return;
            }
            HotkeyKeyDecision::ReleasedAndFocusSearch => {
                self.focus_panel_host_if_unlocked(window, cx);
            }
            HotkeyKeyDecision::PassThrough => {}
        }

        if key == "escape" {
            if self.group_popover_open {
                self.group_popover_open = false;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.context_menu.is_some() {
                self.context_menu = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.vault_ui.editor_open {
                self.vault_ui.editor_open = false;
                self.focus_panel_host(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.content_editing_id.is_some() {
                self.close_content_editor(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.alias_editing_id.is_some() || self.group_editing_id.is_some() {
                self.close_note_and_group_editor(window, cx);
                cx.stop_propagation();
                return;
            }
            let pass_focused = self
                .vault_ui
                .passphrase_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            if pass_focused {
                let has_val = !self.vault_ui.passphrase_input.read(cx).value().is_empty();
                if has_val {
                    self.vault_ui
                        .passphrase_input
                        .update(cx, |s, cx| s.set_value("", window, cx));
                } else {
                    self.active_tab = FilterTab::All;
                    self.focus_panel_host(window, cx);
                    self.refresh_items_with_scroll(cx, true);
                }
                cx.stop_propagation();
                return;
            }
        }

        if key == "enter" && secondary && self.content_editing_id.is_some() {
            self.save_content_edit(false, true, window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "s" && secondary && !mods.alt {
            if self.content_editing_id.is_some() {
                self.save_content_edit(false, false, window, cx);
                cx.stop_propagation();
                return;
            }
            if self.alias_editing_id.is_some() || self.group_editing_id.is_some() {
                self.commit_alias_edit(window, cx);
                cx.stop_propagation();
                return;
            }
        }

        let in_subform = self.is_subform_focused(window, cx);
        if key == "z" && secondary && !mods.shift && !mods.alt {
            let search_focused = self
                .search_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window);
            let search_empty = self.search_input.read(cx).value().is_empty();
            let has_undo = self.undo_stack.has_valid_at(Instant::now());
            if should_handle_undo_shortcut(in_subform, search_focused, search_empty, has_undo) {
                self.undo_last_delete(cx);
                cx.stop_propagation();
                return;
            }
        }

        if in_subform {
            return;
        }

        match key {
            "up" if secondary && mods.shift => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
                    && summary.is_top_pinned()
                {
                    let id = summary.id;
                    self.move_pinned_and_follow(id, PinMoveDirection::Up, cx);
                }
                cx.stop_propagation();
            }
            "down" if secondary && mods.shift => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
                    && summary.is_top_pinned()
                {
                    let id = summary.id;
                    self.move_pinned_and_follow(id, PinMoveDirection::Down, cx);
                }
                cx.stop_propagation();
            }
            "up" if mods.shift && !secondary => {
                if !self.rows.is_empty() && self.active_tab != FilterTab::Accounts {
                    let cur = self.active_index.unwrap_or(0);
                    let next = cur.saturating_sub(1);
                    self.multi_selection.select_range(&self.rows, cur, next);
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "down" if mods.shift && !secondary => {
                if !self.rows.is_empty() && self.active_tab != FilterTab::Accounts {
                    if self
                        .active_index
                        .is_some_and(|cur| cur + 4 >= self.rows.len())
                    {
                        let _ = self.maybe_load_more(cx);
                    }
                    let cur = self.active_index.unwrap_or(0);
                    let next = (cur + 1).min(self.rows.len() - 1);
                    self.multi_selection.select_range(&self.rows, cur, next);
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "up" => {
                if !self.rows.is_empty() {
                    self.multi_selection.clear();
                    let next = match self.active_index {
                        Some(cur) => cur.saturating_sub(1),
                        None => self.rows.len() - 1,
                    };
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "down" => {
                if !self.rows.is_empty() {
                    self.multi_selection.clear();
                    if self
                        .active_index
                        .is_some_and(|cur| cur + 4 >= self.rows.len())
                    {
                        let _ = self.maybe_load_more(cx);
                    }
                    let next = match self.active_index {
                        Some(cur) => (cur + 1).min(self.rows.len() - 1),
                        None => 0,
                    };
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "pageup" => {
                if !self.rows.is_empty() {
                    self.multi_selection.clear();
                    let next = self.active_index.unwrap_or(0).saturating_sub(7);
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "pagedown" => {
                if !self.rows.is_empty() {
                    self.multi_selection.clear();
                    if self
                        .active_index
                        .is_some_and(|cur| cur + 10 >= self.rows.len())
                    {
                        let _ = self.maybe_load_more(cx);
                    }
                    let next = (self.active_index.unwrap_or(0) + 7).min(self.rows.len() - 1);
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "home" if self.search_query.is_empty() && !secondary => {
                if !self.rows.is_empty() {
                    self.multi_selection.clear();
                    self.select_index(0, cx);
                }
                cx.stop_propagation();
            }
            "end" if self.search_query.is_empty() && !secondary => {
                if !self.rows.is_empty() {
                    self.multi_selection.clear();
                    let _ = self.maybe_load_more(cx);
                    self.select_index(self.rows.len() - 1, cx);
                }
                cx.stop_propagation();
            }
            "enter" => {
                if self.multi_selection.is_bar_active() {
                    let sep = if mods.shift { " " } else { "\n" };
                    self.execute_multi_merge_paste(sep, cx);
                } else {
                    self.activate_selected(mods.shift, cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                if self.multi_selection.clear() {
                    cx.notify();
                } else if self.active_group.is_some() {
                    self.active_group = None;
                    self.fetch_limit = INITIAL_FETCH_LIMIT;
                    self.refresh_items_with_scroll(cx, true);
                } else if !self.search_query.is_empty() || self.pending_search_query.is_some() {
                    self.pending_search_query = None;
                    self.search_debounce_task = None;
                    self.search_query.clear();
                    self.fetch_limit = INITIAL_FETCH_LIMIT;
                    self.search_input
                        .update(cx, |state, cx| state.set_value("", window, cx));
                    self.refresh_items_with_scroll(cx, true);
                } else {
                    (self.on_request)(PanelRequest::HideWindow);
                }
                cx.stop_propagation();
            }
            "\\" if secondary => {
                self.toggle_compact(window, cx);
                cx.stop_propagation();
            }
            "p" if secondary => {
                self.toggle_pin_selected(cx);
                cx.stop_propagation();
            }
            "t" if secondary => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
                {
                    (self.on_request)(PanelRequest::PinToScreen(summary.id));
                }
                cx.stop_propagation();
            }
            "e" if secondary => {
                self.begin_content_edit(window, cx);
                cx.stop_propagation();
            }
            "f2" if !secondary && !mods.alt => {
                self.begin_alias_edit(window, cx);
                cx.stop_propagation();
            }
            "m" if secondary => {
                self.begin_alias_edit(window, cx);
                cx.stop_propagation();
            }
            "g" if secondary => {
                self.begin_group_edit(window, cx);
                cx.stop_propagation();
            }
            "n" if secondary => {
                self.active_tab = FilterTab::Accounts;
                let cfg = self.runtime.snapshot_config();
                if self
                    .runtime
                    .vault
                    .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
                {
                    if self.is_slim {
                        self.toggle_compact(window, cx);
                    }
                    self.vault_ui.open_new(window, cx);
                }
                self.refresh_items_with_scroll(cx, true);
                cx.stop_propagation();
            }
            "delete" | "backspace" if secondary || mods.alt => {
                self.delete_selected(cx);
                cx.stop_propagation();
            }
            "f" if secondary => {
                let focus = self.search_input.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                cx.stop_propagation();
            }
            _ if secondary && key.len() == 1 => {
                if let Some(digit) = key.chars().next().and_then(|c| c.to_digit(10))
                    && (1..=9).contains(&digit)
                {
                    self.activate_slot(digit as usize, cx);
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    /// Renders the floating Apple Liquid Glass group filter popover (`w=182, r=18`) anchored under
    /// the filter strip with live per-group counts, check indicator, hairline divider, and `+ New Group`.
    pub(super) fn render_group_popover_overlay(
        &self,
        slim_visual: bool,
        popover_progress: f32,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.group_popover_open || slim_visual || self.active_tab == FilterTab::Accounts {
            return None;
        }

        let dot_colors = [
            palette.accent_blue,
            palette.accent_green,
            palette.accent_purple,
            palette.accent_amber,
            glass.text_muted,
        ];

        let all_active = self.active_group.is_none();
        let all_count_str = self.total_count.to_string();
        let popover_top = 86.0 - (1.0 - popover_progress) * 6.0;
        let popover_opacity = (popover_progress * 1.8).clamp(0.0, 1.0);

        let mut card = div()
            .id("group-popover-card")
            .occlude()
            .absolute()
            .right(px(46.0))
            .top(px(popover_top))
            .opacity(popover_opacity)
            .w(px(182.0))
            .rounded(px(LayoutSpec::POPOVER_RADIUS))
            .bg(glass.popover_bg)
            .border_1()
            .border_color(glass.popover_border)
            .shadow(glass.popover_glass_shadow())
            .p(px(7.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .id("group-pop-all")
                    .cursor_pointer()
                    .w_full()
                    .h(px(27.0))
                    .rounded_full()
                    .bg(if all_active {
                        glass.accent_soft_bg
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| {
                        if all_active {
                            s
                        } else {
                            s.bg(glass.menu_hover_bg)
                        }
                    })
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_group = None;
                        this.group_popover_open = false;
                        this.refresh_items(cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .when(all_active, |el| {
                                el.child(app_icon(AppIcon::Check, 11.0, glass.accent_text))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .line_height(px(15.0))
                                    .font_weight(if all_active {
                                        ui_weight_bold()
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if all_active {
                                        glass.accent_text
                                    } else {
                                        glass.text_body
                                    })
                                    .truncate()
                                    .child(t!("groups.all_groups").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if all_active {
                                glass.accent_text
                            } else {
                                glass.text_subtle
                            })
                            .child(all_count_str),
                    ),
            );

        let mut scroll_list = div()
            .id("group-popover-scroll")
            .max_h(px(210.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));

        for (idx, g) in self.groups.iter().enumerate() {
            let gid = g.id;
            let active = self.active_group == Some(gid);
            let dot_color = dot_colors[idx % dot_colors.len()];
            let count_str = self
                .group_counts
                .get(&gid)
                .copied()
                .unwrap_or(0)
                .to_string();
            scroll_list = scroll_list.child(
                div()
                    .id(SharedString::from(format!("group-pop-{}", gid.0)))
                    .cursor_pointer()
                    .w_full()
                    .h(px(27.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(if active {
                        glass.accent_soft_bg
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(glass.menu_hover_bg) })
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_group = Some(gid);
                        this.group_popover_open = false;
                        this.refresh_items(cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(if active {
                                app_icon(AppIcon::Check, 11.0, glass.accent_text)
                            } else {
                                div()
                                    .size(px(6.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(dot_color)
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .line_height(px(15.0))
                                    .font_weight(if active {
                                        ui_weight_bold()
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if active {
                                        glass.accent_text
                                    } else {
                                        glass.text_body
                                    })
                                    .truncate()
                                    .child(g.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if active {
                                glass.accent_text
                            } else {
                                glass.text_subtle
                            })
                            .child(count_str),
                    ),
            );
        }

        if self.groups.is_empty() {
            scroll_list = scroll_list.child(
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .text_size(px(10.5))
                    .text_color(glass.text_muted)
                    .child(t!("groups.empty").to_string()),
            );
        }

        card = card.child(scroll_list);
        card = card.child(
            div()
                .w_full()
                .px(px(6.0))
                .py(px(2.0))
                .child(div().w_full().h(px(1.0)).bg(glass.divider)),
        );
        card = card.child(
            div()
                .id("group-pop-new")
                .cursor_pointer()
                .w_full()
                .h(px(28.0))
                .rounded_full()
                .hover(|s| s.bg(glass.accent_soft_bg))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.5))
                .line_height(px(15.0))
                .font_weight(ui_weight_bold())
                .text_color(glass.accent_primary)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.group_popover_open = false;
                    this.open_note_and_group_editor(false, window, cx);
                }))
                .child(t!("groups.new_btn").to_string()),
        );

        Some(
            div()
                .id("group-popover-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.group_popover_open = false;
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _, _, cx| {
                        this.group_popover_open = false;
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    pub(super) fn execute_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.context_menu = None;
        match action {
            ContextMenuAction::ClipPaste { id, plain } => {
                let _ = self.runtime.execute_paste_with_mode(id, plain, false);
                (self.on_request)(PanelRequest::AfterPaste);
            }
            ContextMenuAction::ClipCopyOnly(id) => {
                let _ = self.runtime.execute_paste_with_mode(id, false, true);
                cx.notify();
            }
            ContextMenuAction::ClipCopyFilePaths(id) => {
                self.copy_file_paths_for_clip(id, cx);
            }
            ContextMenuAction::ClipCleanPaste { id, mode } => {
                self.clean_paste_text_clip(id, mode, cx);
            }
            ContextMenuAction::ClipPinToScreen(id) => {
                (self.on_request)(PanelRequest::PinToScreen(id));
                cx.notify();
            }
            ContextMenuAction::ClipToggleTopPin { id, is_top_pinned } => {
                self.toggle_top_pin_and_follow(id, is_top_pinned, cx);
            }
            ContextMenuAction::ClipMovePinned { id, direction } => {
                self.move_pinned_and_follow(id, direction, cx);
            }
            ContextMenuAction::ClipCopyOcr(ocr_text) => {
                let payload = ClipboardPayload::Text { plain: ocr_text };
                let _ = PlatformBridge::write_clipboard(self.runtime.platform.as_ref(), &payload);
                cx.notify();
            }
            ContextMenuAction::ClipToggleFavorite(id) => {
                let _ = self.runtime.service.toggle_pin(id);
                self.refresh_items(cx);
            }
            ContextMenuAction::ClipEditAlias => {
                self.begin_alias_edit(window, cx);
            }
            ContextMenuAction::ClipAssignGroup => {
                self.begin_group_edit(window, cx);
            }
            ContextMenuAction::ClipEditContent => {
                self.begin_content_edit(window, cx);
            }
            ContextMenuAction::ClipDelete(id) => {
                self.delete_clip_with_undo(id, cx);
            }
            ContextMenuAction::VaultAutofill { entry, action } => {
                self.runtime.execute_vault_autofill(entry, action);
                (self.on_request)(PanelRequest::AfterPaste);
            }
            ContextMenuAction::VaultEdit(entry) => {
                if self.is_slim {
                    self.toggle_compact(window, cx);
                }
                self.vault_ui.open_edit(&entry, window, cx);
                cx.notify();
            }
            ContextMenuAction::VaultDelete(id) => {
                let _ = self.runtime.vault.delete_entry(id);
                self.refresh_items(cx);
            }
        }
    }

    /// Renders a Liquid Glass elevated context menu (`r=16`) on right-click whose rendered entries,
    /// exact height, and bottom-edge upward flip coordinates all derive from a single `Vec<ContextMenuEntry>` list.
    pub(super) fn render_context_menu_overlay(
        &self,
        slim_visual: bool,
        palette: &ThemePalette,
        glass: &GlassTokens,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let menu_state = self.context_menu.as_ref()?;
        let row = self.rows.get(menu_state.row_index)?;
        let entries = build_context_menu_entries(row);
        if entries.is_empty() {
            return None;
        }

        let cfg = self.runtime.snapshot_config();
        let shadow_margin = crate::shell::window_shadow_margin();
        let shell_border = 1.5_f32;
        let viewport = window.viewport_size();
        let live_w = f32::from(viewport.width) - shadow_margin * 2.0 - shell_border * 2.0;
        let live_h = f32::from(viewport.height) - shadow_margin * 2.0 - shell_border * 2.0;
        let fallback_w = if slim_visual {
            cfg.effective_slim_width()
        } else {
            cfg.effective_dual_width()
        } - shell_border * 2.0;
        let fallback_h = cfg.effective_window_height() - shell_border * 2.0;
        let win_w = if live_w >= 160.0 { live_w } else { fallback_w };
        let win_h = if live_h >= 160.0 { live_h } else { fallback_h };

        let raw_x: f32 = f32::from(menu_state.position.x) - shadow_margin - shell_border;
        let raw_y: f32 = f32::from(menu_state.position.y) - shadow_margin - shell_border;
        let layout = compute_context_menu_layout(&entries, raw_x, raw_y, win_w, win_h);
        let max_card_h = (win_h - CONTEXT_MENU_MARGIN * 2.0).max(120.0);

        let mut card = div()
            .id("context-menu-card")
            .occlude()
            .absolute()
            .left(px(layout.left))
            .top(px(layout.top))
            .w(px(layout.width))
            .max_h(px(max_card_h))
            .overflow_y_scroll()
            .rounded(px(16.0))
            .bg(glass.popover_bg)
            .border_1()
            .border_color(glass.popover_border)
            .shadow(glass.popover_glass_shadow())
            .p(px(CONTEXT_MENU_PAD_Y))
            .flex()
            .flex_col()
            .gap(px(CONTEXT_MENU_ITEM_GAP))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            });

        for entry in entries {
            match entry {
                ContextMenuEntry::Action(item) => {
                    let fg = item.tone.resolve(palette);
                    let is_danger = matches!(item.tone, ContextMenuTone::Danger);
                    let action = item.action;
                    card = card.child(ctx_menu_item(
                        item.id,
                        item.icon,
                        &item.label,
                        fg,
                        is_danger,
                        glass,
                        cx.listener(move |this, _, win, cx| {
                            this.execute_context_menu_action(action.clone(), win, cx);
                        }),
                    ));
                }
                ContextMenuEntry::CleanPasteBar { id } => {
                    card = card.child(render_clean_paste_strip(id, glass, cx));
                }
            }
        }

        Some(
            div()
                .id("context-menu-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.context_menu = None;
                        cx.notify();
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, ev: &gpui_kit::MouseDownEvent, _, cx| {
                        let cfg = this.runtime.snapshot_config();
                        let row_stride = this.effective_row_stride(&cfg);
                        let scroll_top = this.list_state.logical_scroll_top();
                        let hit_row = this.list_viewport_bounds.get().and_then(|bounds| {
                            hit_test_list_row_index(
                                ev.position,
                                bounds,
                                scroll_top,
                                row_stride,
                                this.rows.len(),
                            )
                        });
                        if let Some(idx) = hit_row {
                            (this.on_request)(PanelRequest::HoverPreview(None));
                            this.select_index(idx, cx);
                            this.pointer_hovered_index = None;
                            this.context_menu = Some(super::ContextMenuState {
                                row_index: idx,
                                position: ev.position,
                            });
                        } else {
                            this.context_menu = None;
                        }
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn render_clean_paste_strip(
    id: ClipItemId,
    glass: &GlassTokens,
    cx: &mut Context<'_, HistoryPanel>,
) -> AnyElement {
    let make_btn = |btn_id: &'static str, label: String, mode: TextCleanTransform| {
        div()
            .id(btn_id)
            .cursor_pointer()
            .flex_1()
            .h(px(21.5))
            .rounded_full()
            .bg(glass.card_bg)
            .border_1()
            .border_color(glass.hairline_border)
            .hover(|s| s.bg(glass.accent_soft_bg).text_color(glass.accent_text))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(9.5))
            .line_height(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(glass.text_secondary)
            .on_click(cx.listener(move |this, _, win, cx| {
                this.execute_context_menu_action(
                    ContextMenuAction::ClipCleanPaste { id, mode },
                    win,
                    cx,
                );
            }))
            .child(label)
    };

    div()
        .w_full()
        .h(px(CONTEXT_MENU_CLEAN_BAR_H))
        .rounded(px(11.0))
        .bg(glass.recessed_dock_bg)
        .border_1()
        .border_color(glass.hairline_border)
        .px(px(5.0))
        .py(px(4.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(3.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(make_btn(
                    "ctx-clean-trim",
                    t!("context_menu.clean_trim").to_string(),
                    TextCleanTransform::Trim,
                ))
                .child(make_btn(
                    "ctx-clean-single-line",
                    t!("context_menu.clean_single_line").to_string(),
                    TextCleanTransform::SingleLine,
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(make_btn(
                    "ctx-clean-lower",
                    t!("context_menu.clean_lowercase").to_string(),
                    TextCleanTransform::Lowercase,
                ))
                .child(make_btn(
                    "ctx-clean-upper",
                    t!("context_menu.clean_uppercase").to_string(),
                    TextCleanTransform::Uppercase,
                )),
        )
        .into_any_element()
}

pub(super) fn build_context_menu_entries(row: &RowEntry) -> Vec<ContextMenuEntry> {
    match row {
        RowEntry::Clip(summary) => {
            let id = summary.id;
            let ocr_text = summary.ocr_text.trim();
            let mut items = vec![
                ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-paste",
                    icon: IconName::CornerDownLeft,
                    label: t!("context_menu.paste").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipPaste { id, plain: false },
                }),
                ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-paste-plain",
                    icon: IconName::FileText,
                    label: t!("context_menu.paste_plain").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipPaste { id, plain: true },
                }),
                ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-copy-only",
                    icon: IconName::Copy,
                    label: t!("context_menu.copy_only").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipCopyOnly(id),
                }),
            ];
            if summary.kind == ClipKind::Files {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-copy-paths",
                    icon: IconName::Folder,
                    label: t!("context_menu.copy_file_paths").to_string(),
                    tone: ContextMenuTone::AccentBlue,
                    action: ContextMenuAction::ClipCopyFilePaths(id),
                }));
            }
            if matches!(summary.kind, ClipKind::Text | ClipKind::RichText) {
                items.push(ContextMenuEntry::CleanPasteBar { id });
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-pin-screen",
                icon: IconName::Pin,
                label: t!("context_menu.pin_to_screen").to_string(),
                tone: ContextMenuTone::AccentBlue,
                action: ContextMenuAction::ClipPinToScreen(id),
            }));
            if !ocr_text.is_empty() {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-copy-ocr",
                    icon: IconName::ScanText,
                    label: t!("context_menu.copy_ocr").to_string(),
                    tone: ContextMenuTone::AccentPurple,
                    action: ContextMenuAction::ClipCopyOcr(ocr_text.to_owned()),
                }));
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-top-pin",
                icon: IconName::Pin,
                label: if summary.is_top_pinned() {
                    t!("context_menu.unpin_top").to_string()
                } else {
                    t!("context_menu.pin_top").to_string()
                },
                tone: ContextMenuTone::AccentBlue,
                action: ContextMenuAction::ClipToggleTopPin {
                    id,
                    is_top_pinned: summary.is_top_pinned(),
                },
            }));
            if summary.is_top_pinned() {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-pin-up",
                    icon: IconName::ArrowUp,
                    label: t!("context_menu.move_pin_up").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipMovePinned {
                        id,
                        direction: PinMoveDirection::Up,
                    },
                }));
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-pin-down",
                    icon: IconName::ArrowDown,
                    label: t!("context_menu.move_pin_down").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipMovePinned {
                        id,
                        direction: PinMoveDirection::Down,
                    },
                }));
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-pin-first",
                    icon: IconName::ChevronsUp,
                    label: t!("context_menu.move_pin_top").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipMovePinned {
                        id,
                        direction: PinMoveDirection::Top,
                    },
                }));
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-favorite",
                icon: if summary.is_pinned {
                    IconName::StarOff
                } else {
                    IconName::Star
                },
                label: if summary.is_pinned {
                    t!("context_menu.unfavorite").to_string()
                } else {
                    t!("context_menu.favorite").to_string()
                },
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::ClipToggleFavorite(id),
            }));
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-alias",
                icon: IconName::Pencil,
                label: t!("context_menu.edit_alias").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::ClipEditAlias,
            }));
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-group",
                icon: IconName::Folder,
                label: t!("context_menu.assign_group").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::ClipAssignGroup,
            }));
            if matches!(summary.kind, ClipKind::Text | ClipKind::RichText) {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-edit-content",
                    icon: IconName::FileCode,
                    label: t!("context_menu.edit_content").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipEditContent,
                }));
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-del",
                icon: IconName::Trash,
                label: t!("context_menu.delete").to_string(),
                tone: ContextMenuTone::Danger,
                action: ContextMenuAction::ClipDelete(id),
            }));
            items
        }
        RowEntry::Vault(entry) => vec![
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-autofill",
                icon: IconName::Zap,
                label: t!("context_menu.autofill").to_string(),
                tone: ContextMenuTone::AccentBlue,
                action: ContextMenuAction::VaultAutofill {
                    entry: entry.clone(),
                    action: AutofillAction::FullSequence,
                },
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-user",
                icon: IconName::User,
                label: t!("context_menu.paste_user").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::VaultAutofill {
                    entry: entry.clone(),
                    action: AutofillAction::UsernameOnly,
                },
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-pass",
                icon: IconName::KeyRound,
                label: t!("context_menu.paste_pass").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::VaultAutofill {
                    entry: entry.clone(),
                    action: AutofillAction::PasswordOnly,
                },
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-edit",
                icon: IconName::Pencil,
                label: t!("context_menu.edit_vault").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::VaultEdit(entry.clone()),
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-del",
                icon: IconName::Trash,
                label: t!("context_menu.delete").to_string(),
                tone: ContextMenuTone::Danger,
                action: ContextMenuAction::VaultDelete(entry.id),
            }),
        ],
    }
}

pub(super) fn compute_context_menu_height(entries: &[ContextMenuEntry]) -> f32 {
    if entries.is_empty() {
        return CONTEXT_MENU_PAD_Y * 2.0;
    }
    let content_h: f32 = entries
        .iter()
        .map(|entry| match entry {
            ContextMenuEntry::Action(_) => CONTEXT_MENU_ITEM_H,
            ContextMenuEntry::CleanPasteBar { .. } => CONTEXT_MENU_CLEAN_BAR_H,
        })
        .sum();
    CONTEXT_MENU_PAD_Y * 2.0
        + content_h
        + entries.len().saturating_sub(1) as f32 * CONTEXT_MENU_ITEM_GAP
}

pub(super) fn hit_test_list_row_index(
    pos: gpui_kit::Point<gpui_kit::Pixels>,
    bounds: gpui_kit::Bounds<gpui_kit::Pixels>,
    scroll_top: gpui_kit::ListOffset,
    row_stride: f32,
    row_count: usize,
) -> Option<usize> {
    if row_count == 0 || row_stride <= 0.0 || !bounds.contains(&pos) {
        return None;
    }
    let rel_y = f32::from(pos.y) - f32::from(bounds.origin.y);
    let scrolled_y = rel_y + f32::from(scroll_top.offset_in_item);
    if scrolled_y < 0.0 {
        return None;
    }
    let offset = (scrolled_y / row_stride).floor() as usize;
    let idx = scroll_top.item_ix.saturating_add(offset);
    (idx < row_count).then_some(idx)
}

pub(super) fn compute_context_menu_layout(
    entries: &[ContextMenuEntry],
    raw_x: f32,
    raw_y: f32,
    win_w: f32,
    win_h: f32,
) -> ContextMenuLayout {
    let width = CONTEXT_MENU_WIDTH.min((win_w - CONTEXT_MENU_MARGIN * 2.0).max(140.0));
    let height = compute_context_menu_height(entries);
    let visible_h = height.min((win_h - CONTEXT_MENU_MARGIN * 2.0).max(120.0));
    let max_left = (win_w - width - CONTEXT_MENU_MARGIN).max(CONTEXT_MENU_MARGIN);
    let max_top = (win_h - visible_h - CONTEXT_MENU_MARGIN).max(CONTEXT_MENU_MARGIN);
    let left = raw_x.clamp(CONTEXT_MENU_MARGIN, max_left);
    let flipped_upward = raw_y + visible_h + CONTEXT_MENU_MARGIN > win_h;
    let preferred_top = if flipped_upward {
        raw_y - visible_h
    } else {
        raw_y
    };
    let top = preferred_top.clamp(CONTEXT_MENU_MARGIN, max_top);
    ContextMenuLayout {
        left,
        top,
        width,
        height,
        flipped_upward,
    }
}

fn ctx_menu_item(
    id: &'static str,
    icon: IconName,
    label: &str,
    fg: gpui_kit::Hsla,
    is_danger: bool,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover_bg = if is_danger {
        glass.danger_hover_bg
    } else {
        glass.menu_hover_bg
    };
    let active_bg = if is_danger {
        crate::theme::glass::with_alpha(glass.danger_text, 0.18)
    } else {
        glass.accent_soft_bg
    };
    div()
        .id(id)
        .cursor_pointer()
        .w_full()
        .h(px(CONTEXT_MENU_ITEM_H))
        .px(px(10.0))
        .rounded_full()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg))
        .flex()
        .items_center()
        .gap(px(7.5))
        .text_size(px(11.0))
        .line_height(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_click(on_click)
        .child(kit_icon(icon, 11.5, fg))
        .child(label.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use clipboardx_model::{ClipSummary, LayoutSpec, SmartSubtype, VaultEntry, VaultEntryId};

    use super::*;

    fn sample_clip_summary(kind: ClipKind, ocr_text: &str) -> ClipSummary {
        ClipSummary {
            id: ClipItemId(1),
            content_hash: "abc".to_owned(),
            kind,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: "hello".to_owned(),
            alias: String::new(),
            ocr_text: ocr_text.to_owned(),
            thumb_ref: None,
            source_app_name: Some("App".to_owned()),
            is_pinned: false,
            pin_order: None,
            group_id: None,
            use_count: 1,
            byte_size: 5,
            meta_json: String::new(),
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
            match_snippet: None,
        }
    }

    fn sample_vault_entry() -> VaultEntry {
        VaultEntry {
            id: VaultEntryId(7),
            title: "GitHub".to_owned(),
            username: "alice".to_owned(),
            password: "secret".to_owned(),
            note: String::new(),
            auto_submit: true,
            pinyin_index: String::new(),
            updated_at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn hit_test_list_row_index_switches_context_menu_target_across_scrolled_rows() {
        let bounds = gpui_kit::Bounds {
            origin: gpui_kit::point(px(20.0), px(100.0)),
            size: gpui_kit::size(px(300.0), px(300.0)),
        };
        let scroll = gpui_kit::ListOffset {
            item_ix: 4,
            offset_in_item: px(15.0),
        };
        // Row 4 occupies y in [100 - 15, 100 + 35) => pos.y = 120 hits row 4.
        assert_eq!(
            hit_test_list_row_index(
                gpui_kit::point(px(80.0), px(120.0)),
                bounds,
                scroll,
                50.0,
                20
            ),
            Some(4)
        );
        // Row 5 occupies y in [135, 185) => pos.y = 150 hits row 5.
        assert_eq!(
            hit_test_list_row_index(
                gpui_kit::point(px(80.0), px(150.0)),
                bounds,
                scroll,
                50.0,
                20
            ),
            Some(5)
        );
        // Outside horizontal bounds => None (dismisses menu).
        assert_eq!(
            hit_test_list_row_index(
                gpui_kit::point(px(350.0), px(150.0)),
                bounds,
                scroll,
                50.0,
                20
            ),
            None
        );
        // Beyond existing rows => None.
        assert_eq!(
            hit_test_list_row_index(
                gpui_kit::point(px(80.0), px(380.0)),
                bounds,
                scroll,
                50.0,
                6
            ),
            None
        );
    }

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

    #[test]
    fn search_debounce_is_immediate_for_clear_and_60ms_for_non_empty() {
        assert_eq!(search_debounce_delay_ms(""), 0);
        assert_eq!(search_debounce_delay_ms("r"), 60);
        assert_eq!(search_debounce_delay_ms("rust"), 60);
    }

    #[test]
    fn undo_shortcut_respects_subform_and_active_search_input() {
        assert!(!should_handle_undo_shortcut(true, false, true, true));
        assert!(!should_handle_undo_shortcut(false, true, false, true));
        assert!(!should_handle_undo_shortcut(false, false, true, false));
        assert!(should_handle_undo_shortcut(false, false, false, true));
        assert!(should_handle_undo_shortcut(false, true, true, true));
    }

    #[test]
    fn context_menu_entries_include_file_paths_and_text_clean_strip() {
        let img_entries =
            build_context_menu_entries(&RowEntry::Clip(sample_clip_summary(ClipKind::Image, "")));
        assert_eq!(img_entries.len(), 9);
        assert_eq!(compute_context_menu_height(&img_entries), 262.0);

        let file_entries =
            build_context_menu_entries(&RowEntry::Clip(sample_clip_summary(ClipKind::Files, "")));
        assert!(
            file_entries
                .iter()
                .any(|e| matches!(e, ContextMenuEntry::Action(it) if it.id == "ctx-copy-paths"))
        );

        let text_entries = build_context_menu_entries(&RowEntry::Clip(sample_clip_summary(
            ClipKind::Text,
            "ocr snippet",
        )));
        assert!(
            text_entries
                .iter()
                .any(|e| matches!(e, ContextMenuEntry::CleanPasteBar { .. }))
        );
        assert!(
            text_entries
                .iter()
                .any(|e| matches!(e, ContextMenuEntry::Action(it) if it.id == "ctx-edit-content"))
        );
        // 11 standard items (26px each) + 1 clean bar (54px) + 11 gaps (2px) + 12px padding = 374px
        assert_eq!(compute_context_menu_height(&text_entries), 374.0);

        let vault_entries = build_context_menu_entries(&RowEntry::Vault(sample_vault_entry()));
        assert_eq!(vault_entries.len(), 5);
        assert_eq!(compute_context_menu_height(&vault_entries), 150.0);
    }

    #[test]
    fn context_menu_bottom_click_flips_upward_without_clipping_delete_item() {
        let entries = build_context_menu_entries(&RowEntry::Clip(sample_clip_summary(
            ClipKind::Text,
            "ocr text",
        )));
        let layout = compute_context_menu_layout(
            &entries,
            260.0,
            390.0,
            LayoutSpec::WINDOW_SLIM_WIDTH,
            LayoutSpec::WINDOW_HEIGHT,
        );
        assert!(layout.flipped_upward);
        assert_eq!(layout.height, 374.0);
        assert!(
            layout.left >= CONTEXT_MENU_MARGIN
                && layout.left + layout.width
                    <= LayoutSpec::WINDOW_SLIM_WIDTH - CONTEXT_MENU_MARGIN
        );
        assert!(
            layout.top >= CONTEXT_MENU_MARGIN
                && layout.top + layout.height <= LayoutSpec::WINDOW_HEIGHT - CONTEXT_MENU_MARGIN
        );

        let upper = compute_context_menu_layout(
            &entries,
            80.0,
            40.0,
            LayoutSpec::WINDOW_DUAL_WIDTH,
            LayoutSpec::WINDOW_HEIGHT,
        );
        assert!(!upper.flipped_upward);
        assert_eq!(upper.top, 40.0);
        assert_eq!(upper.left, 80.0);

        // Narrower custom slim window (e.g. 280px live viewport) clamps right edge cleanly inside bounds.
        let narrow = compute_context_menu_layout(&entries, 250.0, 200.0, 280.0, 360.0);
        assert!(narrow.left >= CONTEXT_MENU_MARGIN);
        assert!(narrow.left + narrow.width <= 280.0 - CONTEXT_MENU_MARGIN + 0.01);
        assert!(narrow.top >= CONTEXT_MENU_MARGIN);
    }
}
