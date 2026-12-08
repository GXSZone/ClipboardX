//! Keyboard shortcut dispatch, search debounce policy, row activation, and context menu execution.

use std::time::{Duration, Instant};

use cbx_model::{
    ClipItemId, ClipKind, ClipboardPayload, FilterTab, HotkeyKeyDecision, PinMoveDirection,
};
use cbx_platform::AutofillAction;
use cbx_shell_fsm::SearchFocusTrigger;
use cbx_ui_primitives::handle_hotkey_key_down;
use gpui_kit::{App, Context, Focusable, KeyDownEvent, Window};

use super::{
    ContextMenuAction, HistoryPanel, INITIAL_FETCH_LIMIT, PanelRequest, RowEntry,
    SEARCH_DEBOUNCE_MS,
};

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

impl HistoryPanel {
    /// Schedules search refresh: `0ms` immediate reset when clearing input, `60ms` debounce for typing.
    pub(super) fn schedule_search_query(&mut self, text: String, cx: &mut Context<'_, Self>) {
        let delay_ms = search_debounce_delay_ms(&text);
        if delay_ms == 0 {
            self.pending_search_query = None;
            self.search_debounce_task = None;
            if text != self.search_query {
                self.search_query = text;
                self.fetch_limit = INITIAL_FETCH_LIMIT;
                self.active_index = None;
                self.pointer_hovered_index = None;
                self.multi_selection.clear();
                self.refresh_items_with_scroll(cx, true);
            }
            return;
        }
        if self.pending_search_query.as_deref() == Some(text.as_str())
            || (self.pending_search_query.is_none() && self.search_query == text)
        {
            return;
        }
        self.pending_search_query = Some(text.clone());
        self.search_debounce_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.pending_search_query.as_deref() == Some(text.as_str()) {
                    panel.flush_pending_search(cx);
                }
            });
        }));
    }

    /// Synchronously applies any pending debounced search query (called before `Enter` / paste
    /// activation so fast typists never paste a stale pre-filter entry).
    pub(super) fn flush_pending_search(&mut self, cx: &mut Context<'_, Self>) -> bool {
        self.search_debounce_task = None;
        let pending = self.pending_search_query.take();
        let live_text = self.search_input.read(cx).value().to_string();
        let next = pending.unwrap_or(live_text);
        if next == self.search_query {
            return false;
        }
        self.search_query = next;
        self.fetch_limit = INITIAL_FETCH_LIMIT;
        self.active_index = None;
        self.pointer_hovered_index = None;
        self.multi_selection.clear();
        self.refresh_items_with_scroll(cx, true);
        true
    }

    /// Flushes any pending debounced search before activating the currently highlighted entry,
    /// locking the concrete `ClipItemId` so asynchronous `move_to_top_on_use` reorders never mis-paste.
    pub(super) fn activate_selected(&mut self, shift: bool, cx: &mut Context<'_, Self>) {
        self.flush_pending_search(cx);
        let Some(idx) = self.active_index else {
            return;
        };
        let Some(row) = self.rows.get(idx).cloned() else {
            return;
        };
        self.activate_row_entry(row, shift);
    }

    /// Activates a specific clip locked by `ClipItemId` (never re-indexing into a shifting row list).
    pub(super) fn activate_clip_by_id(
        &mut self,
        clip_id: ClipItemId,
        shift: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.flush_pending_search(cx);
        let matched = self
            .rows
            .iter()
            .enumerate()
            .find_map(|(idx, row)| match row {
                RowEntry::Clip(summary) if summary.id == clip_id => Some((idx, summary.clone())),
                _ => None,
            });
        if let Some((cur_idx, summary)) = matched {
            self.select_index(cur_idx, cx);
            self.activate_row_entry(RowEntry::Clip(summary), shift);
            return;
        }
        if let Err(err) = self.runtime.execute_paste(clip_id, shift, false) {
            tracing::warn!(error = %err, "clip activation by id failed");
        }
        (self.on_request)(PanelRequest::AfterPaste);
    }

    pub(super) fn activate_row_entry(&self, row: RowEntry, shift: bool) {
        match row {
            RowEntry::Clip(summary) => {
                if shift && summary.kind == ClipKind::Image && !summary.ocr_text.trim().is_empty() {
                    self.runtime
                        .execute_raw_text_paste(summary.ocr_text.trim().to_owned());
                    (self.on_request)(PanelRequest::AfterPaste);
                    return;
                }
                if let Err(err) = self.runtime.execute_paste(summary.id, shift, false) {
                    tracing::warn!(error = %err, "paste execution failed");
                }
                (self.on_request)(PanelRequest::AfterPaste);
            }
            RowEntry::Vault(entry) => {
                let action = if shift {
                    AutofillAction::PasswordOnly
                } else {
                    AutofillAction::FullSequence
                };
                self.runtime.execute_vault_autofill(entry.id, action);
                (self.on_request)(PanelRequest::AfterPaste);
            }
        }
    }

    pub(super) fn activate_slot(&mut self, one_based_slot: usize, cx: &mut Context<'_, Self>) {
        self.flush_pending_search(cx);
        let Some(idx) = one_based_slot.checked_sub(1) else {
            return;
        };
        let Some(row) = self.rows.get(idx).cloned() else {
            return;
        };
        self.activate_row_entry(row, false);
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
                if plain {
                    let _ = self.runtime.execute_paste_with_mode(id, true, false);
                } else {
                    let _ = self.runtime.execute_paste(id, false, false);
                }
                (self.on_request)(PanelRequest::AfterPaste);
            }
            ContextMenuAction::ClipCopyOnly(id) => {
                let _ = self.runtime.execute_paste_with_mode(id, false, true);
                cx.notify();
            }
            ContextMenuAction::ClipCopyFilePaths(id) => {
                self.copy_file_paths_for_clip(id, cx);
            }
            ContextMenuAction::ClipCleanPaste { id, kind } => {
                self.clean_paste_text_clip(id, kind, cx);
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
                let _ = self.runtime.platform.write_clipboard(&payload);
                self.record_copied_feedback("ocr".to_owned(), cx);
            }
            ContextMenuAction::ClipToggleFavorite(id) => {
                let _ = self.runtime.engine.toggle_favorite(id);
                self.item_cache.remove(&id);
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
            ContextMenuAction::VaultAutofill { id, action } => {
                self.runtime.execute_vault_autofill(id, action);
                (self.on_request)(PanelRequest::AfterPaste);
            }
            ContextMenuAction::VaultEdit(row_meta) => {
                if self.is_slim {
                    self.toggle_compact(window, cx);
                }
                match self.runtime.engine.load_vault_secret(row_meta.id) {
                    Ok(secret) => {
                        self.vault_ui.open_edit(&row_meta, &secret, window, cx);
                        cx.notify();
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "load vault secret for context edit failed");
                        self.revealed_vault_secret = None;
                        self.refresh_items(cx);
                    }
                }
            }
            ContextMenuAction::VaultDelete(id) => {
                let _ = self.runtime.engine.delete_vault_entry(id);
                if self
                    .revealed_vault_secret
                    .as_ref()
                    .is_some_and(|(vid, _)| *vid == id)
                {
                    self.revealed_vault_secret = None;
                }
                self.refresh_items(cx);
            }
        }
    }

    pub(super) fn is_subform_focused(&self, window: &Window, cx: &App) -> bool {
        if self.vault_ui.editor_open
            || self.alias_editing_id.is_some()
            || self.group_editing_id.is_some()
            || self.content_editing_id.is_some()
            || self.confirm_clear_open
            || self.is_color_picker_open()
            || self.is_lan_drop_open()
        {
            return true;
        }
        let pass_focus = self.vault_ui.passphrase_input.read(cx).focus_handle(cx);
        pass_focus.is_focused(window)
    }

    pub(super) fn has_active_ime_composition(&self, cx: &App) -> bool {
        if [
            &self.search_input,
            &self.alias_input,
            &self.group_input,
            &self.tag_input,
        ]
        .into_iter()
        .any(|input| input.read(cx).is_composing())
        {
            return true;
        }
        if self.content_editing_id.is_some() && self.content_input.read(cx).is_composing() {
            return true;
        }
        self.vault_ui.has_ime_composition(cx)
    }

    pub(super) fn handle_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.has_active_ime_composition(cx) {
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
                self.restore_root_focus_if_unlocked(window, cx);
            }
            HotkeyKeyDecision::PassThrough => {}
        }

        if key == "escape" {
            if self.is_lan_drop_open() {
                self.close_lan_drop_modal(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.is_color_picker_open() {
                self.close_color_picker(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.batch_group_modal_open {
                self.close_batch_group_modal(window, cx);
                cx.stop_propagation();
                return;
            }
            if self.confirm_clear_open {
                self.confirm_clear_open = false;
                self.scoped_clear_ids = None;
                self.focus_for_trigger(SearchFocusTrigger::SubmodalDismissed, window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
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
                self.focus_for_trigger(SearchFocusTrigger::SubmodalDismissed, window, cx);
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
                    self.retarget_tab_spring(FilterTab::All);
                    self.revealed_vault_secret = None;
                    self.focus_for_trigger(SearchFocusTrigger::SubmodalDismissed, window, cx);
                    self.refresh_items_with_scroll(cx, true);
                }
                cx.stop_propagation();
                return;
            }
        }

        if key == "enter" && self.confirm_clear_open {
            self.confirm_clear_unpinned_history(window, cx);
            cx.stop_propagation();
            return;
        }

        if key == "enter" && secondary && self.content_editing_id.is_some() {
            self.save_content_edit(false, mods.shift, window, cx);
            cx.stop_propagation();
            return;
        }

        let search_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let search_empty = self.search_input.read(cx).value().is_empty();
        let in_subform = self.is_subform_focused(window, cx);

        if key == "z" && secondary && !mods.shift && !mods.alt {
            let has_undo = self.undo_stack.has_valid_at(Instant::now());
            if should_handle_undo_shortcut(in_subform, search_focused, search_empty, has_undo) {
                self.undo_last_delete(cx);
                cx.stop_propagation();
                return;
            }
        }

        if self.is_color_picker_open() {
            match key {
                "enter" => {
                    self.commit_active_color_picker(window, cx);
                    cx.stop_propagation();
                }
                "up" => {
                    self.nudge_color_picker(0, -1, cx);
                    cx.stop_propagation();
                }
                "down" => {
                    self.nudge_color_picker(0, 1, cx);
                    cx.stop_propagation();
                }
                "left" => {
                    self.nudge_color_picker(-1, 0, cx);
                    cx.stop_propagation();
                }
                "right" => {
                    self.nudge_color_picker(1, 0, cx);
                    cx.stop_propagation();
                }
                _ => {}
            }
            return;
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
                if !self.is_slim && !self.rows.is_empty() && self.active_tab != FilterTab::Accounts
                {
                    self.batch_manage_mode = true;
                    let cur = self.active_index.unwrap_or(0);
                    let next = cur.saturating_sub(1);
                    self.multi_selection.select_range(&self.rows, cur, next);
                    self.select_index(next, cx);
                }
                cx.stop_propagation();
            }
            "down" if mods.shift && !secondary => {
                if !self.is_slim && !self.rows.is_empty() && self.active_tab != FilterTab::Accounts
                {
                    self.batch_manage_mode = true;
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
                    if !self.is_dual_batch_mode() {
                        self.multi_selection.clear();
                    }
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
                    if !self.is_dual_batch_mode() {
                        self.multi_selection.clear();
                    }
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
            "space" | " " if !secondary && !mods.alt && (!search_focused || search_empty) => {
                if self.is_slim {
                    if let Some(idx) = self.active_index {
                        let req = self.hover_preview_request_for_index(idx, true);
                        (self.on_request)(PanelRequest::HoverPreview(req));
                    }
                } else if self
                    .selected_item
                    .as_ref()
                    .is_some_and(|it| it.summary.kind == ClipKind::Image)
                {
                    self.image_actual_size = !self.image_actual_size;
                    cx.notify();
                }
                cx.stop_propagation();
            }
            "enter" => {
                if self.is_dual_batch_mode() {
                    if self.multi_selection.has_selection() {
                        let sep = if mods.shift { " " } else { "\n" };
                        self.execute_multi_merge_paste(sep, cx);
                    }
                } else {
                    self.activate_selected(mods.shift, cx);
                }
                cx.stop_propagation();
            }
            "escape" => {
                if self.is_dual_batch_mode() {
                    self.exit_batch_manage_mode(cx);
                } else if self.multi_selection.clear() {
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
                    self.focus_panel_host(window, cx);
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
            "k" if secondary => {
                if self.active_tab != FilterTab::Accounts {
                    if self.is_slim {
                        self.begin_group_edit(window, cx);
                    } else {
                        self.context_menu = None;
                        self.group_popover_open = !self.group_popover_open;
                        cx.notify();
                    }
                }
                cx.stop_propagation();
            }
            "p" if secondary => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
                {
                    (self.on_request)(PanelRequest::PinToScreen(summary.id));
                }
                cx.stop_propagation();
            }
            "t" if secondary => {
                self.toggle_pin_selected(cx);
                cx.stop_propagation();
            }
            "s" if secondary => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
                {
                    let id = summary.id;
                    let _ = self.runtime.engine.toggle_favorite(id);
                    self.item_cache.remove(&id);
                    self.refresh_items(cx);
                }
                cx.stop_propagation();
            }
            "o" if secondary => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Clip(summary)) = self.rows.get(idx)
                    && !summary.ocr_text.trim().is_empty()
                {
                    let payload = ClipboardPayload::Text {
                        plain: summary.ocr_text.trim().to_owned(),
                    };
                    let _ = self.runtime.platform.write_clipboard(&payload);
                    self.record_copied_feedback("ocr".to_owned(), cx);
                }
                cx.stop_propagation();
            }
            "u" if secondary => {
                if let Some(idx) = self.active_index
                    && let Some(RowEntry::Vault(entry)) = self.rows.get(idx)
                {
                    self.runtime
                        .execute_vault_autofill(entry.id, AutofillAction::UsernameOnly);
                    (self.on_request)(PanelRequest::AfterPaste);
                }
                cx.stop_propagation();
            }
            "e" if secondary => {
                if let Some(idx) = self.active_index {
                    match self.rows.get(idx).cloned() {
                        Some(RowEntry::Vault(row_meta)) => {
                            if self.is_slim {
                                self.toggle_compact(window, cx);
                            }
                            if let Ok(secret) = self.runtime.engine.load_vault_secret(row_meta.id) {
                                self.vault_ui.open_edit(&row_meta, &secret, window, cx);
                                cx.notify();
                            }
                        }
                        Some(RowEntry::Clip(summary)) => {
                            if matches!(summary.kind, ClipKind::Text | ClipKind::RichText) {
                                self.begin_content_edit(window, cx);
                            } else {
                                self.begin_alias_edit(window, cx);
                            }
                        }
                        None => {}
                    }
                }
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
                self.retarget_tab_spring(FilterTab::Accounts);
                self.revealed_vault_secret = None;
                self.refresh_items_with_scroll(cx, true);
                if self.runtime.render_snapshot().vault_unlocked {
                    if self.is_slim {
                        self.toggle_compact(window, cx);
                    }
                    self.vault_ui.open_new(window, cx);
                }
                cx.stop_propagation();
            }
            "a" if secondary && !mods.shift && !mods.alt && (!search_focused || search_empty) => {
                if !self.is_slim && self.active_tab != FilterTab::Accounts && !self.rows.is_empty()
                {
                    self.batch_manage_mode = true;
                    let _ = self.multi_selection.toggle_all_unprotected(&self.rows);
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            "delete" if !secondary && !mods.alt && (!search_focused || search_empty) => {
                self.delete_selected(cx);
                cx.stop_propagation();
            }
            "backspace"
                if !secondary
                    && !mods.alt
                    && self.is_dual_batch_mode()
                    && (!search_focused || search_empty) =>
            {
                self.delete_selected(cx);
                cx.stop_propagation();
            }
            "delete" | "backspace" if secondary || mods.alt => {
                if mods.shift && self.active_tab != FilterTab::Accounts && !self.is_slim {
                    self.open_clear_unpinned_prompt(cx);
                } else {
                    self.delete_selected(cx);
                }
                cx.stop_propagation();
            }
            "f" if secondary => {
                (self.on_request)(PanelRequest::CloseExternalContextMenu);
                self.runtime
                    .platform
                    .window_frame
                    .set_main_window_no_activate_click(false);
                self.focus_for_trigger(SearchFocusTrigger::ExplicitShortcut, window, cx);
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
