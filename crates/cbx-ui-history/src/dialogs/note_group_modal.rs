//! Helpers for the Note, Group & #Tags organize popover sections.

use cbx_domain::{ClipItemId, DsRadius, DsType, GroupId};
use cbx_ui_primitives::{
    KeycapTone, KitIcon, ThemePalette, input_shield, keycap_pill, kit_icon,
    reset_blind_drag_click_guard, settings_close_button, spx, was_blind_drag_consumed,
};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, MouseButton, SharedString, div, px};

use super::{HistoryPanel, editor_toolbar_pill, modal_group_chip};

impl HistoryPanel {
    /// Renders the ungrouped chip plus one selectable chip per existing custom group.
    pub(super) fn render_organize_group_chips(
        &self,
        current_gid: Option<GroupId>,
        target_item_id: ClipItemId,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let mut group_chips = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(spx(ui_scale, 5.0)))
            .child(modal_group_chip(
                "group-chip-none".into(),
                cbx_runtime::t!("groups.ungrouped").to_string(),
                current_gid.is_none(),
                ui_scale,
                palette,
                cx.listener(move |this, _, _, cx| {
                    this.assign_item_group(target_item_id, None, cx);
                }),
            ));

        for g in &self.groups {
            let gid = g.id;
            group_chips = group_chips.child(
                modal_group_chip(
                    SharedString::from(format!("group-chip-{}", gid.0)),
                    g.name.clone(),
                    current_gid == Some(gid),
                    ui_scale,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.assign_item_group(target_item_id, Some(gid), cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.delete_custom_group(gid, cx);
                    }),
                ),
            );
        }
        group_chips.into_any_element()
    }

    /// Renders the popover header with shortcut keycap and close button.
    pub(super) fn render_organize_modal_header(
        &self,
        group_badge: &'static str,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(ui_scale, 6.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(spx(ui_scale, DsType::SUB_PX)))
                    .line_height(px(spx(ui_scale, DsType::SUB_LH)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(cbx_runtime::t!("organize.title").to_string()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(keycap_pill(
                        group_badge,
                        KeycapTone::Default,
                        DsType::MICRO_PX,
                        ui_scale,
                        palette,
                    ))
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
            .into_any_element()
    }

    /// Renders the alias text input row inside the organize popover.
    pub(super) fn render_organize_alias_input(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
    ) -> AnyElement {
        div()
            .w_full()
            .h(px(spx(ui_scale, 28.0)))
            .rounded(px(spx(ui_scale, DsRadius::CONTROL)))
            .bg(palette.bg_recessed)
            .px(px(spx(ui_scale, 9.0)))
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
                        .text_size(px(spx(ui_scale, DsType::SUB_PX)))
                        .into_any_element(),
                )),
            )
            .into_any_element()
    }

    /// Renders the group chip scroll area and inline create-group input row.
    pub(super) fn render_organize_group_section(
        &self,
        group_chips: AnyElement,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .rounded(px(spx(ui_scale, DsRadius::ROW)))
            .bg(palette.bg_surface)
            .pt(px(spx(ui_scale, 6.0)))
            .px(px(spx(ui_scale, 8.0)))
            .pb(px(spx(ui_scale, 7.0)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 5.0)))
            .child(
                div()
                    .text_size(px(spx(ui_scale, DsType::MICRO_PX)))
                    .line_height(px(spx(ui_scale, DsType::MICRO_LH)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_placeholder)
                    .child(cbx_runtime::t!("organize.group_label").to_string()),
            )
            .child(
                div()
                    .id("group-chips-scroll")
                    .max_h(px(spx(ui_scale, 64.0)))
                    .overflow_y_scroll()
                    .child(group_chips),
            )
            .child(
                div()
                    .w_full()
                    .h(px(spx(ui_scale, 26.0)))
                    .rounded(px(spx(ui_scale, DsRadius::PILL)))
                    .bg(palette.bg_recessed)
                    .pl(px(spx(ui_scale, 8.0)))
                    .pr(px(spx(ui_scale, 4.0)))
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 5.0)))
                    .child(
                        div().flex_1().min_w_0().child(input_shield(
                            "group-input-shield",
                            Input::new(&self.group_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(spx(ui_scale, DsType::CAPTION_PX)))
                                .into_any_element(),
                        )),
                    )
                    .child(editor_toolbar_pill(
                        "group-create-btn",
                        cbx_runtime::t!("groups.new_btn").to_string(),
                        palette.bg_subcard,
                        palette.accent_blue_ink,
                        ui_scale,
                        cx.listener(|this, _, win, cx| {
                            this.commit_group_create(win, cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    /// Renders the cancel and save footer action buttons.
    pub(super) fn render_organize_modal_footer(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .h(px(spx(ui_scale, 26.0)))
            .flex()
            .items_center()
            .justify_end()
            .gap(px(spx(ui_scale, 6.0)))
            .child(
                div()
                    .id("alias-cancel-btn")
                    .debug_selector(|| "alias-cancel-btn".to_owned())
                    .cursor_pointer()
                    .h(px(spx(ui_scale, 26.0)))
                    .px(px(spx(ui_scale, 10.0)))
                    .rounded(px(spx(ui_scale, DsRadius::CONTROL)))
                    .bg(palette.bg_subcard)
                    .shadow(palette.segmented_pill_shadows())
                    .hover(|s| s.bg(palette.bg_hover))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(spx(ui_scale, DsType::SUB_PX)))
                    .line_height(px(spx(ui_scale, DsType::SUB_LH)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(|this, _, win, cx| {
                        if !was_blind_drag_consumed() {
                            this.close_note_and_group_editor(win, cx);
                        }
                    }))
                    .child(cbx_runtime::t!("vault.cancel_btn").to_string()),
            )
            .child(
                div()
                    .id("alias-save-btn")
                    .debug_selector(|| "alias-save-btn".to_owned())
                    .cursor_pointer()
                    .h(px(spx(ui_scale, 26.0)))
                    .px(px(spx(ui_scale, 10.0)))
                    .rounded(px(spx(ui_scale, DsRadius::CONTROL)))
                    .bg(palette.accent_blue)
                    .hover(|s| s.opacity(0.9))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(spx(ui_scale, 5.0)))
                    .text_size(px(spx(ui_scale, DsType::SUB_PX)))
                    .line_height(px(spx(ui_scale, DsType::SUB_LH)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_on_primary)
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(|this, _, win, cx| {
                        if !was_blind_drag_consumed() {
                            this.commit_alias_edit(win, cx);
                        }
                    }))
                    .child(kit_icon(
                        KitIcon::Check,
                        spx(ui_scale, 12.0),
                        palette.accent_on_primary,
                    ))
                    .child(cbx_runtime::t!("organize.save_btn").to_string()),
            )
            .into_any_element()
    }
}
