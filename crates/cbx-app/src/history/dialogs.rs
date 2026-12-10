//! Zero-border floating modals for note/group editing and unpinned history clear confirmation,
//! plus the inline multi-line text/code content editor and PNG disk export dialog for [`HistoryPanel`].

use cbx_model::{ClipItemId, ClipKind, ClipboardPayload, GroupId, SmartSubtype};
use cbx_ui_primitives::{
    KitIcon, ThemePalette, input_shield, kit_icon, mono_font_family, settings_close_button, spx,
    textarea_shield, was_blind_drag_consumed,
};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, MouseButton, SharedString, Window, div, px, relative,
};

use crate::focus_driver::{focus_text_input, focus_textarea};
use crate::platform_bridge::ui_weight_bold;

use super::{HistoryPanel, PanelRequest, RowEntry};

fn is_zh_locale() -> bool {
    crate::i18n::current_locale()
        .to_ascii_lowercase()
        .starts_with("zh")
}

impl HistoryPanel {
    pub(super) fn begin_alias_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_note_and_group_editor(true, window, cx);
    }

    pub(super) fn begin_group_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.open_note_and_group_editor(false, window, cx);
    }

    /// Opens the floating note and group modal for the currently selected clip item.
    pub(super) fn open_note_and_group_editor(
        &mut self,
        focus_alias: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let resolved = self
            .selected_item
            .as_ref()
            .map(|it| (it.summary.id, it.summary.alias.clone()))
            .or_else(|| {
                let idx = self.active_index?;
                match self.rows.get(idx)? {
                    RowEntry::Clip(summary) => Some((summary.id, summary.alias.clone())),
                    RowEntry::Vault(_) => None,
                }
            });
        let Some((target_id, initial_alias)) = resolved else {
            return;
        };

        self.group_popover_open = false;
        self.confirm_clear_open = false;
        self.scoped_clear_ids = None;
        self.batch_group_modal_open = false;
        self.color_picker = None;
        self.context_menu = None;
        self.content_editing_id = None;
        self.alias_editing_id = Some(target_id);
        self.group_editing_id = Some(target_id);
        self.alias_input
            .update(cx, |s, cx| s.set_value(initial_alias, window, cx));
        self.group_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.tag_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        if focus_alias {
            focus_text_input(&self.alias_input, None, window, cx);
        } else {
            focus_text_input(&self.group_input, None, window, cx);
        }
        cx.notify();
    }

    pub(super) fn close_note_and_group_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.focus_for_trigger(
            cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
            window,
            cx,
        );
        cx.notify();
    }

    pub(super) fn commit_alias_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let Some(id) = self.alias_editing_id.or(self.group_editing_id) else {
            return;
        };
        let text = self.alias_input.read(cx).value().to_string();
        if let Err(err) = self.runtime.engine.update_alias(id, text) {
            tracing::warn!(error = %err, "update alias failed");
        }
        let pending_group = self.group_input.read(cx).value().trim().to_owned();
        if !pending_group.is_empty()
            && let Ok(gid) = self.runtime.engine.create_group(pending_group)
        {
            let _ = self.runtime.engine.assign_group(id, Some(gid));
        }
        let pending_tags = self.tag_input.read(cx).value().trim().to_owned();
        if !pending_tags.is_empty() {
            self.tag_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            for part in pending_tags.split([',', '，', ' ', '\t']) {
                let clean = part.trim().trim_start_matches('#').trim();
                if !clean.is_empty() {
                    let _ = self.runtime.engine.add_item_tag(id, clean);
                }
            }
        }
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.item_cache.remove(&id);
        self.focus_for_trigger(
            cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
            window,
            cx,
        );
        self.refresh_items(cx);
    }

    pub(super) fn assign_item_group(
        &mut self,
        item_id: ClipItemId,
        group_id: Option<GroupId>,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(err) = self.runtime.engine.assign_group(item_id, group_id) {
            tracing::warn!(error = %err, "assign group failed");
        }
        self.item_cache.remove(&item_id);
        self.refresh_items(cx);
    }

    pub(super) fn commit_group_create(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.batch_group_modal_open {
            self.commit_batch_group_create(window, cx);
            return;
        }
        let Some(item_id) = self.group_editing_id.or(self.alias_editing_id) else {
            return;
        };
        let name = self.group_input.read(cx).value().trim().to_owned();
        if !name.is_empty()
            && let Ok(gid) = self.runtime.engine.create_group(name)
        {
            self.group_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.assign_item_group(item_id, Some(gid), cx);
        }
    }

    pub(super) fn delete_custom_group(&mut self, gid: GroupId, cx: &mut Context<'_, Self>) {
        if self.runtime.engine.delete_group(gid).is_ok() {
            if self.active_group == Some(gid) {
                self.active_group = None;
            }
            self.item_cache.clear();
            self.refresh_items(cx);
        }
    }

    pub(super) fn confirm_clear_unpinned_history(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.confirm_clear_open = false;
        if let Some(scoped_ids) = self.scoped_clear_ids.take() {
            self.execute_scoped_clear_unpinned(scoped_ids, window, cx);
            return;
        }
        self.multi_selection.clear();
        self.batch_manage_mode = false;
        self.focus_for_trigger(
            cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
            window,
            cx,
        );
        cx.notify();

        let engine = self.runtime.engine.clone();
        cx.spawn(async move |this, cx| {
            let removed = cx
                .background_executor()
                .spawn(async move { engine.clear_unpinned().unwrap_or(0) })
                .await;
            let _ = this.update(cx, |panel, cx| {
                panel.runtime.reconcile_paste_queue_against_snapshot();
                panel.item_cache.clear();
                panel.refresh_items_with_scroll(cx, true);
                panel.show_toast(
                    crate::t!("settings.storage.clear_unpinned_msg", count = removed).to_string(),
                    cx,
                );
            });
        })
        .detach();
    }

    /// Opens the inline multi-line editor for editable text clip items.
    pub(super) fn begin_content_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.is_slim {
            self.toggle_compact(window, cx);
        }
        let target_id_opt = self
            .selected_item
            .as_ref()
            .map(|it| it.summary.id)
            .or_else(|| {
                let idx = self.active_index?;
                match self.rows.get(idx)? {
                    RowEntry::Clip(s) => Some(s.id),
                    RowEntry::Vault(_) => None,
                }
            });
        let Some(target_id) = target_id_opt else {
            return;
        };
        let item = self
            .selected_item
            .clone()
            .filter(|it| it.summary.id == target_id)
            .or_else(|| self.runtime.engine.load_cold_clip(target_id).ok());
        let Some(item) = item else {
            return;
        };
        if !matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText) {
            self.open_note_and_group_editor(true, window, cx);
            return;
        }
        self.group_popover_open = false;
        self.confirm_clear_open = false;
        self.scoped_clear_ids = None;
        self.batch_group_modal_open = false;
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.content_editing_id = Some(item.summary.id);
        let initial = match self.runtime.engine.load_paste_payload(target_id, true) {
            Ok(ClipboardPayload::Text { plain }) | Ok(ClipboardPayload::RichText { plain, .. }) => {
                plain
            }
            _ => item.full_text,
        };
        self.content_input
            .update(cx, |s, cx| s.set_value(initial, window, cx));
        focus_textarea(&self.content_input, None, window, cx);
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

    /// Saves the edited text content either in place via lossless `derived_text` or as a new entry,
    /// optionally pasting immediately.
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
            self.runtime.engine.create_text_item(next_text, alias, gid)
        } else {
            self.runtime
                .engine
                .set_derived_text(source_id, Some(next_text))
                .map(|()| source_id)
        };

        self.focus_for_trigger(
            cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
            window,
            cx,
        );
        self.item_cache.clear();
        self.refresh_items(cx);

        if let Ok(saved_id) = target_id
            && paste_after
        {
            let _ = self.runtime.execute_paste(saved_id, false, false);
            (self.on_request)(PanelRequest::AfterPaste);
        }
    }

    /// Clears any lossless `derived_text` override on `id`, restoring the initial canonical
    /// and platform-native multi-format streams intact.
    pub(super) fn restore_original_content(
        &mut self,
        id: ClipItemId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Err(err) = self.runtime.engine.set_derived_text(id, None) {
            tracing::warn!(error = %err, item_id = id.0, "restore original content failed");
            return;
        }
        if self.content_editing_id == Some(id) {
            self.content_editing_id = None;
            self.focus_for_trigger(
                cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
                window,
                cx,
            );
        }
        self.item_cache.remove(&id);
        self.refresh_items(cx);
        self.show_toast(crate::t!("editor.restored_original_toast").to_string(), cx);
    }

    /// Closes the inline content editor if currently editing `id` and opens the external editor.
    pub(super) fn open_clip_in_external_editor(
        &mut self,
        id: ClipItemId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.content_editing_id == Some(id) {
            self.close_content_editor(window, cx);
        }
        self.runtime.open_in_external_editor(id);
    }

    pub(super) fn close_content_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.content_editing_id = None;
        self.focus_for_trigger(
            cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
            window,
            cx,
        );
        cx.notify();
    }

    pub(super) fn save_image_to_disk(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        let Ok(ClipboardPayload::Image { png_bytes, .. }) =
            self.runtime.engine.load_paste_payload(id, false)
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

    /// Renders the zero-border floating Note & Group modal (`w=404 r=14 bg_window p=[14,16] gap=9`)
    /// with zero dark backdrop scrim.
    pub(super) fn render_note_and_group_modal(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let target_item_id = self.alias_editing_id.or(self.group_editing_id)?;
        let zh = is_zh_locale();

        let current_gid = self
            .selected_item
            .as_ref()
            .filter(|it| it.summary.id == target_item_id)
            .and_then(|it| it.summary.group_id)
            .or_else(|| {
                self.rows.iter().find_map(|r| match r {
                    RowEntry::Clip(s) if s.id == target_item_id => s.group_id,
                    _ => None,
                })
            });

        let modal_title = if zh {
            "备注 · 分组 · #标签"
        } else {
            "Note, Group & #Tags"
        };
        let alias_label = if zh {
            "备注别名（支持搜索与拼音匹配）"
        } else {
            "Note / Alias (searchable)"
        };
        let group_label = if zh {
            "所属分组（右键标签可删除自定义分组）"
        } else {
            "Assigned Group (right-click to delete)"
        };
        let save_label = if zh {
            "保存备注 ↵"
        } else {
            "Save Note ↵"
        };

        let mut group_chips = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(spx(ui_scale, 6.0)))
            .child({
                let active = current_gid.is_none();
                let label = if active {
                    format!("● {}", crate::t!("groups.ungrouped"))
                } else {
                    crate::t!("groups.ungrouped").to_string()
                };
                div()
                    .id("group-chip-none")
                    .cursor_pointer()
                    .px(px(spx(ui_scale, 8.0)))
                    .py(px(spx(ui_scale, 3.5)))
                    .rounded(px(spx(ui_scale, 6.0)))
                    .bg(if active {
                        palette.accent_blue_soft
                    } else {
                        palette.bg_surface
                    })
                    .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                    .text_size(px(spx(ui_scale, 9.5)))
                    .line_height(px(spx(ui_scale, 13.0)))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.accent_blue
                    } else {
                        palette.text_secondary
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.assign_item_group(target_item_id, None, cx);
                        }
                    }))
                    .child(label)
            });

        for g in &self.groups {
            let gid = g.id;
            let active = current_gid == Some(gid);
            let label = if active {
                format!("● {}", g.name)
            } else {
                g.name.clone()
            };
            group_chips = group_chips.child(
                div()
                    .id(SharedString::from(format!("group-chip-{}", gid.0)))
                    .cursor_pointer()
                    .px(px(spx(ui_scale, 8.0)))
                    .py(px(spx(ui_scale, 3.5)))
                    .rounded(px(spx(ui_scale, 6.0)))
                    .bg(if active {
                        palette.accent_blue_soft
                    } else {
                        palette.bg_surface
                    })
                    .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                    .text_size(px(spx(ui_scale, 9.5)))
                    .line_height(px(spx(ui_scale, 13.0)))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.accent_blue
                    } else {
                        palette.text_secondary
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.assign_item_group(target_item_id, Some(gid), cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_custom_group(gid, cx);
                        }),
                    )
                    .child(label),
            );
        }

        let card = div()
            .id("note-group-modal-card")
            .occlude()
            .w(px(spx(ui_scale, 404.0)))
            .max_w_full()
            .rounded(px(spx(ui_scale, 14.0)))
            .bg(palette.bg_window)
            .shadow(palette.modal_menu_shadows())
            .py(px(spx(ui_scale, 14.0)))
            .px(px(spx(ui_scale, 16.0)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 9.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(ui_scale, 8.0)))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 13.0)))
                            .line_height(px(spx(ui_scale, 18.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_primary)
                            .child(modal_title),
                    )
                    .child(settings_close_button(
                        "note-group-close-btn",
                        ui_scale,
                        false,
                        palette,
                        cx.listener(|this, _, win, cx| {
                            this.close_note_and_group_editor(win, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(spx(ui_scale, 5.0)))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_muted)
                            .child(alias_label),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(spx(ui_scale, 30.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.bg_surface)
                            .px(px(spx(ui_scale, 10.0)))
                            .flex()
                            .items_center()
                            .child(
                                div().flex_1().min_w_0().child(input_shield(
                                    "alias-input-shield",
                                    Input::new(&self.alias_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .cleanable(true)
                                        .text_size(px(spx(ui_scale, 11.0)))
                                        .into_any_element(),
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_muted)
                            .child(group_label),
                    )
                    .child(
                        div()
                            .id("group-chips-scroll")
                            .max_h(px(spx(ui_scale, 76.0)))
                            .overflow_y_scroll()
                            .child(group_chips),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(spx(ui_scale, 28.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.bg_surface)
                            .pl(px(spx(ui_scale, 10.0)))
                            .pr(px(spx(ui_scale, 5.0)))
                            .flex()
                            .items_center()
                            .gap(px(spx(ui_scale, 6.0)))
                            .child(
                                div().flex_1().min_w_0().child(input_shield(
                                    "group-input-shield",
                                    Input::new(&self.group_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .text_size(px(spx(ui_scale, 10.5)))
                                        .into_any_element(),
                                )),
                            )
                            .child(
                                div()
                                    .id("group-create-btn")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .px(px(spx(ui_scale, 8.0)))
                                    .py(px(spx(ui_scale, 3.0)))
                                    .rounded(px(spx(ui_scale, 6.0)))
                                    .bg(palette.bg_subcard)
                                    .hover(|s| s.bg(palette.accent_blue_soft))
                                    .text_size(px(spx(ui_scale, 9.5)))
                                    .line_height(px(spx(ui_scale, 13.0)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.accent_blue)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.commit_group_create(win, cx);
                                        }
                                    }))
                                    .child(crate::t!("groups.new_btn").to_string()),
                            ),
                    ),
            )
            .child(self.render_modal_tag_editor_section(target_item_id, ui_scale, palette, cx))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(spx(ui_scale, 7.0)))
                    .child(
                        div()
                            .id("alias-cancel-btn")
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 27.0)))
                            .px(px(spx(ui_scale, 12.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.bg_surface)
                            .hover(|s| s.bg(palette.bg_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 10.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.close_note_and_group_editor(win, cx);
                                }
                            }))
                            .child(crate::t!("vault.cancel_btn").to_string()),
                    )
                    .child(
                        div()
                            .id("alias-save-btn")
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 27.0)))
                            .px(px(spx(ui_scale, 13.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.accent_blue)
                            .hover(|s| s.opacity(0.92))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 10.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.accent_on_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.commit_alias_edit(win, cx);
                                }
                            }))
                            .child(save_label),
                    ),
            );

        Some(
            div()
                .id("note-group-modal-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .px(px(spx(ui_scale, 12.0)))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, win, cx| {
                        this.close_note_and_group_editor(win, cx);
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// Renders the zero-border floating confirmation modal for clearing unpinned history
    /// (`w=404 r=14 bg_window p=[14,16] gap=9`) with zero dark backdrop scrim.
    pub(super) fn render_confirm_clear_modal(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.confirm_clear_open {
            return None;
        }
        let zh = is_zh_locale();
        let (title_str, desc_str) = if let Some(scoped_ids) = self.scoped_clear_ids.as_ref() {
            (
                crate::t!("multi_select.clear_scoped_title", count = scoped_ids.len()).to_string(),
                crate::t!("multi_select.clear_scoped_desc").to_string(),
            )
        } else if zh {
            (
                "确认清除普通剪贴板历史？".to_owned(),
                "将清除未收藏、未置顶的普通历史条目并释放本地空间。已收藏项、自定义分组项及 vault.db 账号保险箱数据 100% 完整保留。".to_owned(),
            )
        } else {
            (
                "Clear Unpinned Clipboard History?".to_owned(),
                "Removes unpinned regular history entries and reclaims disk space. Favorites, grouped items, and encrypted vault.db credentials remain untouched.".to_owned(),
            )
        };
        let cancel_str = if zh { "取消 (Esc)" } else { "Cancel (Esc)" };
        let confirm_str = if zh { "确认清除" } else { "Clear History" };

        let card = div()
            .id("confirm-clear-modal-card")
            .occlude()
            .w(px(spx(ui_scale, 404.0)))
            .max_w_full()
            .rounded(px(spx(ui_scale, 14.0)))
            .bg(palette.bg_window)
            .shadow(palette.modal_menu_shadows())
            .py(px(spx(ui_scale, 14.0)))
            .px(px(spx(ui_scale, 16.0)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 9.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 10.0)))
                    .child(
                        div()
                            .size(px(spx(ui_scale, 28.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.accent_red_soft)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(kit_icon(
                                KitIcon::Trash,
                                spx(ui_scale, 14.0),
                                palette.accent_red,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(spx(ui_scale, 13.0)))
                            .line_height(px(spx(ui_scale, 18.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_primary)
                            .child(title_str),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(spx(ui_scale, 10.5)))
                    .line_height(px(spx(ui_scale, 16.0)))
                    .text_color(palette.text_muted)
                    .child(desc_str),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(spx(ui_scale, 7.0)))
                    .child(
                        div()
                            .id("confirm-clear-cancel-btn")
                            .debug_selector(|| "confirm-clear-cancel-btn".to_owned())
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 27.0)))
                            .px(px(spx(ui_scale, 12.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.bg_surface)
                            .hover(|s| s.bg(palette.bg_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 10.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                this.confirm_clear_open = false;
                                this.scoped_clear_ids = None;
                                this.focus_for_trigger(
                                    cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
                                    win,
                                    cx,
                                );
                                cx.notify();
                            }))
                            .child(cancel_str),
                    )
                    .child(
                        div()
                            .id("confirm-clear-submit-btn")
                            .debug_selector(|| "confirm-clear-submit-btn".to_owned())
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 27.0)))
                            .px(px(spx(ui_scale, 13.0)))
                            .rounded(px(spx(ui_scale, 8.0)))
                            .bg(palette.accent_red)
                            .hover(|s| s.opacity(0.92))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 10.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.accent_on_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.confirm_clear_unpinned_history(win, cx);
                                }
                            }))
                            .child(confirm_str),
                    ),
            );

        Some(
            div()
                .id("confirm-clear-modal-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .px(px(spx(ui_scale, 12.0)))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, win, cx| {
                        this.confirm_clear_open = false;
                        this.scoped_clear_ids = None;
                        this.focus_for_trigger(
                            cbx_shell_fsm::SearchFocusTrigger::SubmodalDismissed,
                            win,
                            cx,
                        );
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// Renders the inline multi-line text/code content editor inside the right-pane preview surface.
    pub(super) fn render_content_editor_card(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let ui_scale = self.runtime.snapshot_config().ui_scale_factor();
        let current_val = self.content_input.read(cx).value();
        let line_count = current_val.lines().count().max(1);
        let char_count = current_val.chars().count();
        let editing_id = self.content_editing_id;
        let has_derived = editing_id.is_some_and(|eid| {
            self.selected_item
                .as_ref()
                .filter(|it| it.summary.id == eid)
                .is_some_and(|it| it.summary.has_derived_text())
                || self
                    .rows
                    .iter()
                    .any(|r| matches!(r, RowEntry::Clip(s) if s.id == eid && s.has_derived_text()))
        });
        let (kind_badge, badge_bg, badge_fg) = self
            .selected_item
            .as_ref()
            .map(|it| match it.summary.subtype {
                SmartSubtype::Json => ("JSON", palette.accent_green_soft, palette.accent_green_ink),
                SmartSubtype::Code => ("CODE", palette.accent_purple_soft, palette.accent_purple),
                SmartSubtype::Url => ("URL", palette.accent_blue_soft, palette.accent_blue),
                _ => ("TEXT", palette.bg_control_secondary, palette.text_secondary),
            })
            .unwrap_or(("TEXT", palette.bg_control_secondary, palette.text_secondary));

        div()
            .size_full()
            .rounded(px(spx(ui_scale, 12.0)))
            .bg(palette.bg_surface)
            .pt(px(spx(ui_scale, 12.0)))
            .px(px(spx(ui_scale, 14.0)))
            .pb(px(spx(ui_scale, 12.0)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 9.0)))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(spx(ui_scale, 6.0)))
                            .child(
                                div()
                                    .size(px(spx(ui_scale, 7.0)))
                                    .rounded(px(999.0))
                                    .bg(palette.accent_blue),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(ui_scale, 12.5)))
                                    .line_height(px(spx(ui_scale, 16.0)))
                                    .font_weight(ui_weight_bold())
                                    .text_color(palette.text_primary)
                                    .child(crate::t!("editor.title").to_string()),
                            )
                            .child(
                                div()
                                    .px(px(spx(ui_scale, 6.0)))
                                    .py(px(spx(ui_scale, 2.0)))
                                    .rounded(px(spx(ui_scale, 5.0)))
                                    .bg(badge_bg)
                                    .font_family(mono_font_family())
                                    .text_size(px(spx(ui_scale, 9.0)))
                                    .line_height(px(spx(ui_scale, 12.0)))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(badge_fg)
                                    .child(kind_badge),
                            )
                            .when(has_derived, |el| {
                                el.child(
                                    div()
                                        .px(px(spx(ui_scale, 6.0)))
                                        .py(px(spx(ui_scale, 2.0)))
                                        .rounded(px(spx(ui_scale, 5.0)))
                                        .bg(palette.accent_amber_soft)
                                        .text_size(px(spx(ui_scale, 9.0)))
                                        .line_height(px(spx(ui_scale, 12.0)))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.accent_amber_ink)
                                        .child(crate::t!("editor.derived_badge").to_string()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(spx(ui_scale, 5.0)))
                            .when_some(editing_id.filter(|_| has_derived), |el, eid| {
                                el.child(
                                    div()
                                        .id("content-edit-restore-btn")
                                        .debug_selector(|| "content-edit-restore-btn".to_owned())
                                        .cursor_pointer()
                                        .px(px(spx(ui_scale, 8.0)))
                                        .py(px(spx(ui_scale, 3.0)))
                                        .rounded(px(spx(ui_scale, 6.0)))
                                        .bg(palette.accent_amber_soft)
                                        .hover(|s| s.opacity(0.86))
                                        .text_size(px(spx(ui_scale, 9.5)))
                                        .line_height(px(spx(ui_scale, 13.0)))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.accent_amber_ink)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            if !was_blind_drag_consumed() {
                                                this.restore_original_content(eid, win, cx);
                                            }
                                        }))
                                        .child(crate::t!("editor.restore_original").to_string()),
                                )
                            })
                            .when_some(editing_id, |el, eid| {
                                el.child(
                                    div()
                                        .id("content-edit-external-btn")
                                        .debug_selector(|| "content-edit-external-btn".to_owned())
                                        .cursor_pointer()
                                        .px(px(spx(ui_scale, 8.0)))
                                        .py(px(spx(ui_scale, 3.0)))
                                        .rounded(px(spx(ui_scale, 6.0)))
                                        .bg(palette.bg_control_secondary)
                                        .hover(|s| s.opacity(0.86))
                                        .text_size(px(spx(ui_scale, 9.5)))
                                        .line_height(px(spx(ui_scale, 13.0)))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_secondary)
                                        .on_click(cx.listener(move |this, _, win, cx| {
                                            if !was_blind_drag_consumed() {
                                                this.open_clip_in_external_editor(eid, win, cx);
                                            }
                                        }))
                                        .child(crate::t!("editor.open_external").to_string()),
                                )
                            })
                            .child(
                                div()
                                    .id("content-edit-format-btn")
                                    .cursor_pointer()
                                    .px(px(spx(ui_scale, 8.0)))
                                    .py(px(spx(ui_scale, 3.0)))
                                    .rounded(px(spx(ui_scale, 6.0)))
                                    .bg(palette.bg_control_secondary)
                                    .hover(|s| s.opacity(0.86))
                                    .text_size(px(spx(ui_scale, 9.5)))
                                    .line_height(px(spx(ui_scale, 13.0)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.format_content_editor(win, cx);
                                        }
                                    }))
                                    .child(crate::t!("editor.format").to_string()),
                            )
                            .child(
                                div()
                                    .id("content-edit-trim-btn")
                                    .cursor_pointer()
                                    .px(px(spx(ui_scale, 8.0)))
                                    .py(px(spx(ui_scale, 3.0)))
                                    .rounded(px(spx(ui_scale, 6.0)))
                                    .bg(palette.bg_control_secondary)
                                    .hover(|s| s.opacity(0.86))
                                    .text_size(px(spx(ui_scale, 9.5)))
                                    .line_height(px(spx(ui_scale, 13.0)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.trim_content_editor(win, cx);
                                        }
                                    }))
                                    .child(crate::t!("editor.trim").to_string()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(px(spx(ui_scale, 10.0)))
                    .bg(palette.bg_subcard)
                    .overflow_hidden()
                    .px(px(spx(ui_scale, 10.0)))
                    .py(px(spx(ui_scale, 8.0)))
                    .child(textarea_shield(
                        "content-editor-shield",
                        Textarea::new(&self.content_input)
                            .appearance(false)
                            .bordered(false)
                            .h(relative(1.0))
                            .p_0()
                            .font_family(mono_font_family())
                            .text_size(px(spx(ui_scale, 11.5)))
                            .line_height(px(spx(ui_scale, 17.5)))
                            .text_color(palette.text_primary)
                            .into_any_element(),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .px(px(spx(ui_scale, 2.0)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .text_color(palette.accent_blue)
                            .child(
                                crate::t!("editor.status", lines = line_count, chars = char_count)
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .text_color(palette.text_muted)
                            .child(crate::t!("editor.shortcut_hint").to_string()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(spx(ui_scale, 6.0)))
                            .child(
                                div()
                                    .id("content-edit-cancel")
                                    .cursor_pointer()
                                    .h(px(spx(ui_scale, 30.0)))
                                    .px(px(spx(ui_scale, 11.0)))
                                    .rounded(px(spx(ui_scale, 8.0)))
                                    .bg(palette.bg_control_secondary)
                                    .hover(|s| s.opacity(0.86))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(spx(ui_scale, 10.5)))
                                    .line_height(px(spx(ui_scale, 14.0)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.close_content_editor(win, cx);
                                        }
                                    }))
                                    .child(crate::t!("vault.cancel_btn").to_string()),
                            )
                            .child(
                                div()
                                    .id("content-edit-save-new")
                                    .cursor_pointer()
                                    .h(px(spx(ui_scale, 30.0)))
                                    .px(px(spx(ui_scale, 11.0)))
                                    .rounded(px(spx(ui_scale, 8.0)))
                                    .bg(palette.bg_control_secondary)
                                    .hover(|s| s.opacity(0.86))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(spx(ui_scale, 10.5)))
                                    .line_height(px(spx(ui_scale, 14.0)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.save_content_edit(true, false, win, cx);
                                        }
                                    }))
                                    .child(crate::t!("preview.save_as_new").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(spx(ui_scale, 6.0)))
                            .child(
                                div()
                                    .id("content-edit-save-in-place")
                                    .debug_selector(|| "content-edit-save-in-place".to_owned())
                                    .cursor_pointer()
                                    .h(px(spx(ui_scale, 30.0)))
                                    .px(px(spx(ui_scale, 12.0)))
                                    .rounded(px(spx(ui_scale, 8.0)))
                                    .bg(palette.accent_blue_soft)
                                    .hover(|s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(spx(ui_scale, 10.5)))
                                    .line_height(px(spx(ui_scale, 14.0)))
                                    .font_weight(ui_weight_bold())
                                    .text_color(palette.accent_blue)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.save_content_edit(false, false, win, cx);
                                        }
                                    }))
                                    .child(crate::t!("editor.save_in_place").to_string()),
                            )
                            .child(
                                div()
                                    .id("content-edit-save-paste")
                                    .cursor_pointer()
                                    .h(px(spx(ui_scale, 30.0)))
                                    .px(px(spx(ui_scale, 13.0)))
                                    .rounded(px(spx(ui_scale, 8.0)))
                                    .bg(palette.accent_blue)
                                    .hover(|s| s.opacity(0.92))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(spx(ui_scale, 11.0)))
                                    .line_height(px(spx(ui_scale, 15.0)))
                                    .font_weight(ui_weight_bold())
                                    .text_color(palette.accent_on_primary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.save_content_edit(false, true, win, cx);
                                        }
                                    }))
                                    .child(crate::t!("preview.save_and_paste").to_string()),
                            ),
                    ),
            )
            .into_any_element()
    }
}
