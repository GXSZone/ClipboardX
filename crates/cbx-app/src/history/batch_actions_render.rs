//! GPUI rendering methods for dual-pane batch management mode: header strip, right-pane dock,
//! group-assignment modal and their small button/chip builders.
//!
//! Moved verbatim from `history/batch_actions.rs`; behavior is unchanged.

use cbx_ui_primitives::{
    AppIcon, KitIcon, ThemePalette, app_icon, input_shield, kit_icon, reset_blind_drag_click_guard,
    settings_close_button, spx, was_blind_drag_consumed,
};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, MouseButton, SharedString, Window, div, px,
};

use crate::platform_bridge::ui_weight_bold;

use super::super::shared_ui::{centered_modal_overlay, floating_modal_card, modal_action_btn};
use super::super::{HistoryPanel, PanelRequest};

impl HistoryPanel {
    /// Renders the compact `26px` batch management toolbar directly above the left history list
    /// when dual-pane batch management mode is active.
    pub(in crate::history) fn render_batch_manage_header_strip(
        &self,
        slim_visual: bool,
        is_accounts: bool,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if slim_visual || is_accounts || !self.is_dual_batch_mode() {
            return None;
        }
        let count = self.multi_selection.len();
        let all_unprotected_selected = self
            .multi_selection
            .are_all_unprotected_selected(&self.rows);
        let select_all_label = if all_unprotected_selected {
            cbx_runtime::t!("multi_select.deselect_all").to_string()
        } else {
            cbx_runtime::t!("multi_select.select_all_unprotected").to_string()
        };

        Some(
            div()
                .id("batch-manage-header-strip")
                .debug_selector(|| "batch-manage-header-strip".to_owned())
                .w_full()
                .h(px(spx(ui_scale, 26.0)))
                .px(px(spx(ui_scale, 7.5)))
                .rounded(px(spx(ui_scale, 7.0)))
                .bg(palette.bg_surface)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 5.0)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(spx(ui_scale, 5.0)))
                        .min_w_0()
                        .child(
                            div()
                                .px(px(spx(ui_scale, 6.0)))
                                .py(px(spx(ui_scale, 1.5)))
                                .rounded(px(spx(ui_scale, 5.0)))
                                .bg(if count > 0 {
                                    palette.accent_blue_soft
                                } else {
                                    palette.bg_control_secondary
                                })
                                .text_size(px(spx(ui_scale, 9.5)))
                                .line_height(px(spx(ui_scale, 13.0)))
                                .font_weight(ui_weight_bold())
                                .text_color(if count > 0 {
                                    palette.accent_blue
                                } else {
                                    palette.text_secondary
                                })
                                .child(
                                    cbx_runtime::t!("multi_select.selected_count", count = count)
                                        .to_string(),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(spx(ui_scale, 4.5)))
                        .flex_shrink_0()
                        .child(batch_strip_chip(
                            "batch-select-all-btn",
                            select_all_label,
                            if all_unprotected_selected {
                                palette.accent_blue_soft
                            } else {
                                palette.bg_control_secondary
                            },
                            if all_unprotected_selected {
                                palette.accent_blue
                            } else {
                                palette.text_primary
                            },
                            ui_scale,
                            cx.listener(|this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    let _ = this.multi_selection.toggle_all_unprotected(&this.rows);
                                    cx.notify();
                                }
                            }),
                        ))
                        .child(batch_strip_chip(
                            "batch-clear-unpinned-btn",
                            cbx_runtime::t!("multi_select.clear_unprotected").to_string(),
                            palette.accent_red_soft,
                            palette.accent_red,
                            ui_scale,
                            cx.listener(|this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    this.open_clear_unpinned_prompt(cx);
                                }
                            }),
                        )),
                )
                .into_any_element(),
        )
    }

    /// Renders the bottom batch Action Dock inside the right preview pane while keeping the upper
    /// live image/text preview intact.
    pub(in crate::history) fn render_right_pane_batch_dock(
        &self,
        ui_scale: f32,
        right_pane_width: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.is_dual_batch_mode() {
            return None;
        }
        let count = self.multi_selection.len();
        let has_sel = count > 0;
        let compact_dock = right_pane_width < spx(ui_scale, 390.0);
        let btn_h = spx(ui_scale, 28.0);
        let btn_r = spx(ui_scale, 8.0);

        let del_label = if count > 0 {
            cbx_runtime::t!("multi_select.batch_delete_count", count = count).to_string()
        } else {
            cbx_runtime::t!("multi_select.batch_delete").to_string()
        };

        let left_group = div()
            .flex()
            .items_center()
            .gap(px(spx(ui_scale, 5.5)))
            .min_w_0()
            .child(
                div()
                    .id("multi-batch-delete-btn")
                    .debug_selector(|| "multi-batch-delete-btn".to_owned())
                    .when(has_sel, |d| d.cursor_pointer().hover(|s| s.opacity(0.9)))
                    .when(!has_sel, |d| d.opacity(0.45))
                    .h(px(btn_h))
                    .px(px(spx(ui_scale, 10.5)))
                    .rounded(px(btn_r))
                    .bg(if has_sel {
                        palette.accent_red
                    } else {
                        palette.accent_red_soft
                    })
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 5.0)))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if has_sel && !was_blind_drag_consumed() {
                            this.delete_multi_selected_with_undo(cx);
                        }
                    }))
                    .child(kit_icon(
                        KitIcon::Trash,
                        spx(ui_scale, 12.5),
                        if has_sel {
                            palette.accent_on_primary
                        } else {
                            palette.accent_red
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(spx(ui_scale, 10.5)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(if has_sel {
                                palette.accent_on_primary
                            } else {
                                palette.accent_red
                            })
                            .child(del_label),
                    ),
            )
            .child(batch_dock_secondary_btn(
                "multi-assign-group-btn",
                Some(kit_icon(
                    KitIcon::Folder,
                    spx(ui_scale, 12.5),
                    palette.text_secondary,
                )),
                if compact_dock {
                    String::new()
                } else {
                    cbx_runtime::t!("multi_select.assign_group").to_string()
                },
                has_sel,
                btn_h,
                btn_r,
                ui_scale,
                palette,
                cx.listener(move |this, _, win, cx| {
                    if has_sel && !was_blind_drag_consumed() {
                        this.open_batch_group_modal(win, cx);
                    }
                }),
            ))
            .child(batch_dock_secondary_btn(
                "multi-merge-newline-btn",
                Some(app_icon(
                    AppIcon::Copy,
                    spx(ui_scale, 12.5),
                    palette.text_secondary,
                )),
                cbx_runtime::t!("multi_select.merge_newline_short").to_string(),
                has_sel,
                btn_h,
                btn_r,
                ui_scale,
                palette,
                cx.listener(move |this, ev: &ClickEvent, _, cx| {
                    if has_sel && !was_blind_drag_consumed() {
                        let sep = if ev.modifiers().shift { " " } else { "\n" };
                        this.execute_multi_merge_paste(sep, cx);
                    }
                }),
            ))
            .child(batch_dock_secondary_btn(
                "multi-enqueue-sequential-btn",
                Some(app_icon(
                    AppIcon::Paste,
                    spx(ui_scale, 12.5),
                    palette.accent_blue,
                )),
                if compact_dock {
                    String::new()
                } else {
                    cbx_runtime::t!("multi_select.enqueue_sequential").to_string()
                },
                has_sel,
                btn_h,
                btn_r,
                ui_scale,
                palette,
                cx.listener(move |this, _, _, cx| {
                    if has_sel && !was_blind_drag_consumed() {
                        let ids = this.multi_selection.ordered_ids().to_vec();
                        this.exit_batch_manage_mode(cx);
                        if this.runtime.enqueue_sequential_paste(ids) > 0 {
                            cx.notify();
                            (this.on_request)(PanelRequest::HideWindow);
                        }
                    }
                }),
            ));

        let right_exit = batch_dock_secondary_btn(
            "multi-cancel-btn",
            None,
            cbx_runtime::t!("multi_select.exit_manage").to_string(),
            true,
            btn_h,
            btn_r,
            ui_scale,
            palette,
            cx.listener(|this, _, _, cx| {
                if !was_blind_drag_consumed() {
                    this.exit_batch_manage_mode(cx);
                }
            }),
        );

        Some(
            div()
                .id("right-pane-batch-dock")
                .debug_selector(|| "right-pane-batch-dock".to_owned())
                .w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 6.0)))
                .child(left_group)
                .child(right_exit)
                .into_any_element(),
        )
    }

    /// Renders the zero-border floating modal for assigning all checked clips to an existing
    /// or newly created custom group.
    pub(in crate::history) fn render_batch_group_modal(
        &self,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.batch_group_modal_open {
            return None;
        }
        let count = self.multi_selection.len();
        let title_str =
            cbx_runtime::t!("multi_select.assign_group_title", count = count).to_string();

        let mut chips = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(spx(ui_scale, 6.0)))
            .child(
                div()
                    .id("batch-group-chip-none")
                    .cursor_pointer()
                    .px(px(spx(ui_scale, 9.5)))
                    .py(px(spx(ui_scale, 4.5)))
                    .rounded(px(spx(ui_scale, 7.0)))
                    .bg(palette.bg_surface)
                    .hover(|s| s.bg(palette.bg_hover))
                    .text_size(px(spx(ui_scale, 10.5)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_secondary)
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(|this, _, win, cx| {
                        if !was_blind_drag_consumed() {
                            this.assign_multi_selected_group(None, win, cx);
                        }
                    }))
                    .child(cbx_runtime::t!("multi_select.remove_from_group").to_string()),
            );

        for group in &self.groups {
            let gid = group.id;
            let gname = group.name.clone();
            chips = chips.child(
                div()
                    .id(SharedString::from(format!("batch-group-chip-{}", gid.0)))
                    .cursor_pointer()
                    .px(px(spx(ui_scale, 9.5)))
                    .py(px(spx(ui_scale, 4.5)))
                    .rounded(px(spx(ui_scale, 7.0)))
                    .bg(palette.accent_blue_soft)
                    .hover(|s| s.opacity(0.88))
                    .text_size(px(spx(ui_scale, 10.5)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(ui_weight_bold())
                    .text_color(palette.accent_blue)
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |this, _, win, cx| {
                        if !was_blind_drag_consumed() {
                            this.assign_multi_selected_group(Some(gid), win, cx);
                        }
                    }))
                    .child(gname),
            );
        }

        let card = floating_modal_card(
            "batch-group-modal-card",
            384.0,
            13.0,
            15.0,
            10.0,
            ui_scale,
            palette,
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 8.0)))
                .child(
                    div()
                        .text_size(px(spx(ui_scale, 12.5)))
                        .line_height(px(spx(ui_scale, 17.0)))
                        .font_weight(ui_weight_bold())
                        .text_color(palette.text_primary)
                        .child(title_str),
                )
                .child(settings_close_button(
                    "batch-group-modal-close",
                    ui_scale,
                    false,
                    palette,
                    cx.listener(|this, _, win, cx| {
                        this.close_batch_group_modal(win, cx);
                    }),
                )),
        )
        .child(chips)
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 6.0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(spx(ui_scale, 28.0)))
                        .px(px(spx(ui_scale, 8.5)))
                        .rounded(px(spx(ui_scale, 7.5)))
                        .bg(palette.bg_recessed)
                        .flex()
                        .items_center()
                        .child(input_shield(
                            "batch-group-input-shield",
                            Input::new(&self.group_input)
                                .appearance(false)
                                .cleanable(false)
                                .text_size(px(spx(ui_scale, 11.0)))
                                .into_any_element(),
                        )),
                )
                .child(modal_action_btn(
                    "batch-group-create-submit",
                    cbx_runtime::t!("multi_select.create_and_assign").to_string(),
                    28.0,
                    11.0,
                    10.5,
                    palette.accent_blue,
                    palette.accent_on_primary,
                    ui_weight_bold(),
                    ui_scale,
                    cx.listener(|this, _, win, cx| {
                        this.commit_batch_group_create(win, cx);
                    }),
                )),
        );

        Some(centered_modal_overlay(
            "batch-group-modal-backdrop",
            12.0,
            card,
            ui_scale,
            cx.listener(|this, _, win, cx| {
                this.close_batch_group_modal(win, cx);
            }),
        ))
    }
}

pub(super) fn batch_strip_chip(
    id: &'static str,
    label: String,
    bg: gpui_kit::Hsla,
    fg: gpui_kit::Hsla,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .h(px(spx(ui_scale, 19.5)))
        .px(px(spx(ui_scale, 6.5)))
        .rounded(px(spx(ui_scale, 5.0)))
        .bg(bg)
        .hover(|s| s.opacity(0.86))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, 9.5)))
        .line_height(px(spx(ui_scale, 13.0)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "renders compact borderless secondary buttons inside the right-pane batch dock"
)]
pub(super) fn batch_dock_secondary_btn(
    id: &'static str,
    icon: Option<AnyElement>,
    label: String,
    enabled: bool,
    btn_h: f32,
    btn_r: f32,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let icon_only = label.is_empty();
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(enabled, |d| {
            d.cursor_pointer().hover(|s| s.bg(palette.bg_hover))
        })
        .when(!enabled, |d| d.opacity(0.45))
        .h(px(btn_h))
        .px(px(spx(ui_scale, if icon_only { 8.0 } else { 9.0 })))
        .rounded(px(btn_r))
        .bg(palette.bg_control_secondary)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(spx(ui_scale, 4.5)))
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(on_click)
        .when_some(icon, |el, ic| el.child(ic))
        .when(!icon_only, |el| {
            el.child(
                div()
                    .text_size(px(spx(ui_scale, 10.5)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .child(label),
            )
        })
        .into_any_element()
}
