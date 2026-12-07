//! Inline note/group editor, multi-line text content editor, and PNG export dialog for [`HistoryPanel`].

use cbx_model::{ClipItemId, ClipKind, ClipboardPayload, GroupId, SmartSubtype};
use cbx_ui_primitives::{ThemePalette, input_shield, mono_font_family, was_blind_drag_consumed};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, MouseButton, SharedString, Window, div, px};

use crate::focus_driver::{focus_text_input, focus_textarea};
use crate::platform_bridge::ui_weight_bold;

use super::{HistoryPanel, PanelRequest};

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
        let initial_alias = item.summary.alias.clone();
        self.alias_input
            .update(cx, |s, cx| s.set_value(initial_alias, window, cx));
        self.group_input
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
        self.focus_search(window, cx);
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
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.item_cache.remove(&id);
        self.focus_search(window, cx);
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
            self.runtime.engine.create_text_item(next_text, alias, gid)
        } else {
            self.runtime.engine.update_item_text(source_id, next_text)
        };

        self.focus_search(window, cx);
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
        self.focus_search(window, cx);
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

    /// Renders the unified note (alias) and group management card in the right pane.
    pub(super) fn render_note_and_group_card(
        &self,
        target_item_id: ClipItemId,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let current_gid = self
            .selected_item
            .as_ref()
            .and_then(|it| it.summary.group_id);
        let (ctx_tag, ctx_bg, ctx_fg, ctx_preview) = self
            .selected_item
            .as_ref()
            .map(|it| {
                let (tag, bg, fg) = match it.summary.kind {
                    ClipKind::Image => ("IMG", palette.accent_purple_soft, palette.accent_purple),
                    ClipKind::Files => ("FILE", palette.bg_elevated, palette.text_secondary),
                    ClipKind::Text | ClipKind::RichText => match it.summary.subtype {
                        SmartSubtype::Json => {
                            ("JSON", palette.accent_green_soft, palette.accent_green)
                        }
                        SmartSubtype::Code => {
                            ("CODE", palette.accent_purple_soft, palette.accent_purple)
                        }
                        SmartSubtype::Url => ("URL", palette.accent_blue_soft, palette.accent_blue),
                        SmartSubtype::Jwt => {
                            ("JWT", palette.accent_amber_soft, palette.accent_amber)
                        }
                        SmartSubtype::Color => {
                            ("CLR", palette.accent_blue_soft, palette.accent_blue)
                        }
                        _ => ("TXT", palette.bg_elevated, palette.text_secondary),
                    },
                };
                (tag, bg, fg, it.summary.preview_text.clone())
            })
            .unwrap_or((
                "TXT",
                palette.bg_elevated,
                palette.text_secondary,
                String::new(),
            ));

        let alias_len = self.alias_input.read(cx).value().chars().count();
        let group_count = self.groups.len();

        let mut group_chips = div().w_full().flex().flex_wrap().gap(px(6.0)).child({
            let active = current_gid.is_none();
            div()
                .id("group-chip-none")
                .cursor_pointer()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(7.0))
                .bg(if active {
                    palette.accent_blue_soft
                } else {
                    palette.bg_elevated
                })
                .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                .text_size(px(11.0))
                .line_height(px(14.0))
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
                .child(crate::t!("groups.ungrouped").to_string())
        });

        for g in &self.groups {
            let gid = g.id;
            let active = current_gid == Some(gid);
            group_chips = group_chips.child(
                div()
                    .id(SharedString::from(format!("group-chip-{}", gid.0)))
                    .cursor_pointer()
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(7.0))
                    .bg(if active {
                        palette.accent_blue_soft
                    } else {
                        palette.bg_elevated
                    })
                    .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.accent_blue
                    } else {
                        palette.text_primary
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
                    .when(active, |el| {
                        el.child(
                            div()
                                .size(px(6.0))
                                .rounded(px(999.0))
                                .bg(palette.accent_blue),
                        )
                    })
                    .child(g.name.clone()),
            );
        }

        div()
            .size_full()
            .rounded(px(12.0))
            .bg(palette.bg_surface)
            .pt(px(14.0))
            .px(px(16.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .overflow_hidden()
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
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded(px(999.0))
                                    .bg(palette.accent_blue),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(17.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(palette.text_primary)
                                    .child("备注与分组"),
                            ),
                    )
                    .child(
                        div()
                            .id("note-group-esc-btn")
                            .cursor_pointer()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_muted)
                            .hover(|s| s.text_color(palette.text_primary))
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.close_note_and_group_editor(win, cx);
                                }
                            }))
                            .child("Esc 返回预览"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(8.0))
                    .bg(palette.bg_code)
                    .px(px(10.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(ctx_bg)
                            .font_family(mono_font_family())
                            .text_size(px(9.0))
                            .line_height(px(12.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(ctx_fg)
                            .child(ctx_tag),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .text_color(palette.text_secondary)
                            .truncate()
                            .child(ctx_preview),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .child("自定义备注 / 别名（优先显示于列表首行）"),
                            )
                            .child(
                                div()
                                    .id("alias-clear-btn")
                                    .cursor_pointer()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(palette.text_muted)
                                    .hover(|s| s.text_color(palette.text_primary))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.alias_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                        cx.notify();
                                    }))
                                    .child("清空"),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(32.0))
                            .rounded(px(8.0))
                            .bg(palette.bg_code)
                            .px(px(10.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div().flex_1().min_w_0().child(input_shield(
                                    "alias-input-shield",
                                    Input::new(&self.alias_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .into_any_element(),
                                )),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.0))
                                    .text_color(palette.text_muted)
                                    .child(format!("{alias_len}/40")),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .child("所属分组（单击切换，右键删除）"),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(palette.text_muted)
                                    .child(format!("{group_count} 个分组")),
                            ),
                    )
                    .child(
                        div()
                            .id("group-chips-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(group_chips),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(30.0))
                            .rounded(px(8.0))
                            .bg(palette.bg_code)
                            .pl(px(10.0))
                            .pr(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div().flex_1().min_w_0().child(input_shield(
                                    "group-input-shield",
                                    Input::new(&self.group_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .into_any_element(),
                                )),
                            )
                            .child(
                                div()
                                    .id("group-create-btn")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(5.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.commit_group_create(win, cx);
                                        }
                                    }))
                                    .child("+ 新建"),
                            ),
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
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_muted)
                            .child("右键分组标签可删除分组"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("alias-cancel-btn")
                                    .cursor_pointer()
                                    .px(px(11.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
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
                                    .px(px(13.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(palette.accent_blue)
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.accent_on_primary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.commit_alias_edit(win, cx);
                                        }
                                    }))
                                    .child("保存更改"),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// Renders the inline multi-line text/code content editor in the right pane.
    pub(super) fn render_content_editor_card(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let current_val = self.content_input.read(cx).value();
        let line_count = current_val.lines().count().max(1);
        let char_count = current_val.chars().count();
        let (kind_badge, badge_bg, badge_fg) = self
            .selected_item
            .as_ref()
            .map(|it| match it.summary.subtype {
                SmartSubtype::Json => ("JSON", palette.accent_green_soft, palette.accent_green),
                SmartSubtype::Code => ("CODE", palette.accent_purple_soft, palette.accent_purple),
                SmartSubtype::Url => ("URL", palette.accent_blue_soft, palette.accent_blue),
                _ => ("TEXT", palette.bg_elevated, palette.text_secondary),
            })
            .unwrap_or(("TEXT", palette.bg_elevated, palette.text_secondary));

        div()
            .size_full()
            .rounded(px(12.0))
            .bg(palette.bg_surface)
            .pt(px(14.0))
            .px(px(16.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded(px(999.0))
                                    .bg(palette.accent_green),
                            )
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(17.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(palette.text_primary)
                                    .child(crate::t!("editor.title").to_string()),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(4.0))
                                    .bg(badge_bg)
                                    .font_family(mono_font_family())
                                    .text_size(px(9.0))
                                    .line_height(px(12.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(badge_fg)
                                    .child(kind_badge),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("content-edit-format-btn")
                                    .cursor_pointer()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(9.0))
                                    .line_height(px(12.0))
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
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded(px(5.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(9.0))
                                    .line_height(px(12.0))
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
                    .rounded(px(10.0))
                    .bg(palette.bg_code)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(div().w_full().h(px(2.0)).bg(palette.accent_blue))
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .font_family(mono_font_family())
                            .text_size(px(11.0))
                            .child(input_shield(
                                "content-editor-shield",
                                Textarea::new(&self.content_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .h_full()
                                    .into_any_element(),
                            )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.accent_blue)
                            .child(
                                crate::t!("editor.status", lines = line_count, chars = char_count)
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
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
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("content-edit-cancel")
                                    .cursor_pointer()
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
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
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(7.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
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
                            .id("content-edit-save-paste")
                            .cursor_pointer()
                            .px(px(13.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.accent_blue)
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_on_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.save_content_edit(false, true, win, cx);
                                }
                            }))
                            .child(crate::t!("preview.save_and_paste").to_string()),
                    ),
            )
            .into_any_element()
    }
}
