//! Zero-border elevated context menus (clipboard history and account vault),
//! floating multi-select batch action card, and group-filter popover for [`HistoryPanel`].

use cbx_model::{ClipItemId, ClipKind, FilterTab, PinMoveDirection, VaultEntryId, VaultRowMeta};
use cbx_platform::AutofillAction;
use cbx_ui_primitives::{
    AppIcon, KitIcon, ThemePalette, app_icon, inter_font_family, kit_icon, spx,
    was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, MouseButton, Pixels, Point, SharedString,
    Window, div, px,
};

use crate::platform_bridge::{primary_modifier_is_command, ui_weight_bold, window_shadow_margin};

use super::{HistoryPanel, RowEntry};

pub(super) const HISTORY_CONTEXT_MENU_WIDTH: f32 = 262.0;
pub(super) const VAULT_CONTEXT_MENU_WIDTH: f32 = 206.0;
pub(super) const CONTEXT_MENU_MARGIN: f32 = 8.0;
pub(super) const CONTEXT_MENU_OUTER_PAD: f32 = 8.0;
pub(super) const CONTEXT_MENU_GROUP_PAD: f32 = 3.0;
pub(super) const CONTEXT_MENU_ITEM_H: f32 = 25.0;
pub(super) const CONTEXT_MENU_ITEM_GAP: f32 = 2.0;
pub(super) const CONTEXT_MENU_SECTION_GAP: f32 = 5.0;
pub(super) const VAULT_MENU_SECTION_GAP: f32 = 4.0;
pub(super) const VAULT_MENU_HEADER_H: f32 = 16.0;
pub(super) const CONTEXT_MENU_CLEAN_BLOCK_H: f32 = 49.0;

#[derive(Debug, Clone)]
pub(crate) struct ContextMenuState {
    pub(super) row_index: usize,
    pub(super) position: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextMenuIcon {
    App(AppIcon),
    Kit(KitIcon),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextMenuItemStyle {
    PrimaryDefault,
    Standard,
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextCleanTransform {
    Trim,
    SingleLine,
    Lowercase,
    Uppercase,
}

#[derive(Debug, Clone)]
pub(crate) enum ContextMenuAction {
    ClipPaste {
        id: ClipItemId,
        plain: bool,
    },
    ClipCopyOnly(ClipItemId),
    ClipCopyFilePaths(ClipItemId),
    ClipCleanPaste {
        id: ClipItemId,
        mode: TextCleanTransform,
    },
    ClipPinToScreen(ClipItemId),
    ClipToggleTopPin {
        id: ClipItemId,
        is_top_pinned: bool,
    },
    ClipMovePinned {
        id: ClipItemId,
        direction: PinMoveDirection,
    },
    ClipCopyOcr(String),
    ClipToggleFavorite(ClipItemId),
    ClipEditAlias,
    ClipAssignGroup,
    ClipEditContent,
    ClipDelete(ClipItemId),
    VaultAutofill {
        id: VaultEntryId,
        action: AutofillAction,
    },
    VaultEdit(VaultRowMeta),
    VaultDelete(VaultEntryId),
}

#[derive(Debug, Clone)]
pub(crate) struct ContextMenuItem {
    pub(super) id: &'static str,
    pub(super) icon: ContextMenuIcon,
    pub(super) label: String,
    pub(super) shortcut: Option<String>,
    pub(super) style: ContextMenuItemStyle,
    pub(super) inline_pin_reorder_for: Option<ClipItemId>,
    pub(super) action: ContextMenuAction,
}

#[derive(Debug, Clone)]
pub(crate) enum ContextMenuSection {
    Header(String),
    Group(Vec<ContextMenuItem>),
    CleanPasteBlock { id: ClipItemId },
    DangerItem(Box<ContextMenuItem>),
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltContextMenu {
    pub(super) base_width: f32,
    pub(super) section_gap: f32,
    pub(super) sections: Vec<ContextMenuSection>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContextMenuLayout {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) flipped_upward: bool,
}

fn is_zh_locale() -> bool {
    crate::i18n::current_locale()
        .to_ascii_lowercase()
        .starts_with("zh")
}

fn mod_key(suffix: &str) -> String {
    if primary_modifier_is_command() {
        format!("⌘{suffix}")
    } else {
        format!("^{suffix}")
    }
}

impl HistoryPanel {
    /// Renders the zero-border floating group filter popover (`w=176 r=12 p=8 gap=3`)
    /// anchored below the dual-pane top toolbar group icon button.
    pub(super) fn render_group_popover_overlay(
        &self,
        slim_visual: bool,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.group_popover_open || slim_visual || self.active_tab == FilterTab::Accounts {
            return None;
        }

        let snap = self.runtime.render_snapshot();
        let all_clip_count = snap.clips.len();

        let dot_colors = [
            palette.accent_blue,
            palette.accent_purple,
            palette.accent_green,
            palette.accent_amber,
            palette.text_muted,
        ];

        let all_active = self.active_group.is_none();
        let mut card = div()
            .id("group-popover-card")
            .occlude()
            .absolute()
            .right(px(spx(ui_scale, 12.0)))
            .top(px(spx(ui_scale, 48.0)))
            .w(px(spx(ui_scale, 176.0)))
            .rounded(px(spx(ui_scale, 12.0)))
            .bg(palette.bg_window)
            .shadow(palette.popover_shadows())
            .p(px(spx(ui_scale, 8.0)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 3.0)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .pt(px(spx(ui_scale, 2.0)))
                    .pb(px(spx(ui_scale, 4.0)))
                    .px(px(spx(ui_scale, 8.0)))
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(ui_weight_bold())
                    .text_color(palette.text_placeholder)
                    .child(crate::t!("topbar.group_filter_title").to_string()),
            )
            .child(
                div()
                    .id("group-pop-all")
                    .cursor_pointer()
                    .w_full()
                    .h(px(spx(ui_scale, 27.0)))
                    .rounded(px(spx(ui_scale, 8.0)))
                    .bg(if all_active {
                        palette.accent_blue_soft
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| {
                        if all_active {
                            s
                        } else {
                            s.bg(palette.bg_hover)
                        }
                    })
                    .px(px(spx(ui_scale, 8.0)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_group = None;
                        this.group_popover_open = false;
                        this.refresh_items(cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(spx(ui_scale, 6.0)))
                            .child(
                                div()
                                    .size(px(spx(ui_scale, 6.0)))
                                    .rounded(px(999.0))
                                    .bg(palette.accent_blue),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(ui_scale, 11.0)))
                                    .line_height(px(spx(ui_scale, 15.0)))
                                    .font_weight(if all_active {
                                        ui_weight_bold()
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if all_active {
                                        palette.accent_blue
                                    } else {
                                        palette.text_primary
                                    })
                                    .child(crate::t!("groups.all").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(inter_font_family())
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if all_active {
                                palette.accent_blue
                            } else {
                                palette.text_placeholder
                            })
                            .child(snap.total_clip_count.max(all_clip_count as u64).to_string()),
                    ),
            );

        let mut scroll_list = div()
            .id("group-popover-scroll")
            .max_h(px(spx(ui_scale, 208.0)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, 3.0)));

        for (idx, g) in self.groups.iter().enumerate() {
            let gid = g.id;
            let active = self.active_group == Some(gid);
            let dot_color = dot_colors[(idx + 1) % dot_colors.len()];
            let group_cnt = snap
                .clips
                .iter()
                .filter(|c| c.group_id == Some(gid))
                .count();
            scroll_list = scroll_list.child(
                div()
                    .id(SharedString::from(format!("group-pop-{}", gid.0)))
                    .cursor_pointer()
                    .w_full()
                    .h(px(spx(ui_scale, 27.0)))
                    .flex_shrink_0()
                    .rounded(px(spx(ui_scale, 8.0)))
                    .bg(if active {
                        palette.accent_blue_soft
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                    .px(px(spx(ui_scale, 8.0)))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(ui_scale, 6.0)))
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
                            .gap(px(spx(ui_scale, 6.0)))
                            .child(
                                div()
                                    .size(px(spx(ui_scale, 6.0)))
                                    .rounded(px(999.0))
                                    .flex_shrink_0()
                                    .bg(dot_color),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(spx(ui_scale, 11.0)))
                                    .line_height(px(spx(ui_scale, 15.0)))
                                    .font_weight(if active {
                                        ui_weight_bold()
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if active {
                                        palette.accent_blue
                                    } else {
                                        palette.text_primary
                                    })
                                    .truncate()
                                    .child(g.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(inter_font_family())
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if active {
                                palette.accent_blue
                            } else {
                                palette.text_placeholder
                            })
                            .child(group_cnt.to_string()),
                    ),
            );
        }

        if !self.groups.is_empty() {
            card = card.child(scroll_list);
        }

        card = card.child(
            div()
                .id("group-pop-new")
                .cursor_pointer()
                .w_full()
                .h(px(spx(ui_scale, 27.0)))
                .rounded(px(spx(ui_scale, 8.0)))
                .hover(|s| s.bg(palette.bg_hover))
                .px(px(spx(ui_scale, 8.0)))
                .flex()
                .items_center()
                .text_size(px(spx(ui_scale, 11.0)))
                .line_height(px(spx(ui_scale, 15.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_blue)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.group_popover_open = false;
                    this.open_note_and_group_editor(false, window, cx);
                }))
                .child(crate::t!("groups.new_btn").to_string()),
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
        let zh = is_zh_locale();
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
            .child(
                div()
                    .id("multi-merge-newline-btn")
                    .cursor_pointer()
                    .w_full()
                    .h(px(spx(ui_scale, 26.0)))
                    .rounded(px(spx(ui_scale, 8.0)))
                    .bg(palette.accent_blue)
                    .hover(|s| s.opacity(0.92))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(ui_weight_bold())
                    .text_color(palette.accent_on_primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.execute_multi_merge_paste("\n", cx);
                        }
                    }))
                    .child(nl_label),
            )
            .child(
                div()
                    .id("multi-merge-space-btn")
                    .cursor_pointer()
                    .w_full()
                    .h(px(spx(ui_scale, 26.0)))
                    .rounded(px(spx(ui_scale, 8.0)))
                    .bg(palette.bg_surface)
                    .hover(|s| s.bg(palette.bg_hover))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.execute_multi_merge_paste(" ", cx);
                        }
                    }))
                    .child(sp_label),
            )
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

    /// Renders a borderless `r=14 bg_window` context menu on right-click with `modal_menu_shadows()`,
    /// upward bottom-edge flip protection, and zero backdrop tint.
    pub(super) fn render_context_menu_overlay(
        &self,
        slim_visual: bool,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let menu_state = self.context_menu.as_ref()?;
        let row = self.rows.get(menu_state.row_index)?;
        let built = build_context_menu(row);
        if built.sections.is_empty() {
            return None;
        }

        let cfg = self.runtime.snapshot_config();
        let win_w = if slim_visual {
            cfg.effective_slim_width()
        } else {
            cfg.effective_dual_width()
        };
        let win_h = cfg.effective_window_height();

        let shadow_margin = window_shadow_margin();
        let raw_x: f32 = f32::from(menu_state.position.x) - shadow_margin;
        let raw_y: f32 = f32::from(menu_state.position.y) - shadow_margin;
        let layout = compute_context_menu_layout(&built, ui_scale, raw_x, raw_y, win_w, win_h);

        let mut card = div()
            .id("context-menu-card")
            .occlude()
            .absolute()
            .left(px(layout.left))
            .top(px(layout.top))
            .w(px(layout.width))
            .rounded(px(spx(ui_scale, 14.0)))
            .bg(palette.bg_window)
            .shadow(palette.modal_menu_shadows())
            .p(px(spx(ui_scale, CONTEXT_MENU_OUTER_PAD)))
            .flex()
            .flex_col()
            .gap(px(spx(ui_scale, built.section_gap)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            });

        for section in built.sections {
            match section {
                ContextMenuSection::Header(title) => {
                    card = card.child(
                        div()
                            .w_full()
                            .h(px(spx(ui_scale, VAULT_MENU_HEADER_H)))
                            .px(px(spx(ui_scale, 6.0)))
                            .flex()
                            .items_center()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_muted)
                            .child(title),
                    );
                }
                ContextMenuSection::Group(items) => {
                    let mut group_box = div()
                        .w_full()
                        .rounded(px(spx(ui_scale, 9.0)))
                        .p(px(spx(ui_scale, CONTEXT_MENU_GROUP_PAD)))
                        .flex()
                        .flex_col()
                        .gap(px(spx(ui_scale, CONTEXT_MENU_ITEM_GAP)));
                    for item in items {
                        group_box =
                            group_box.child(render_ctx_menu_row(item, ui_scale, palette, cx));
                    }
                    card = card.child(group_box);
                }
                ContextMenuSection::CleanPasteBlock { id } => {
                    card = card.child(render_clean_paste_block(id, ui_scale, palette, cx));
                }
                ContextMenuSection::DangerItem(item) => {
                    card = card.child(render_ctx_menu_row(*item, ui_scale, palette, cx));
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
                    cx.listener(|this, _, _, cx| {
                        this.context_menu = None;
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }
}

fn render_menu_icon(icon: ContextMenuIcon, size_px: f32, color: gpui_kit::Hsla) -> AnyElement {
    match icon {
        ContextMenuIcon::App(ic) => app_icon(ic, size_px, color),
        ContextMenuIcon::Kit(ic) => kit_icon(ic, size_px, color),
    }
}

type MenuRowClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn render_ctx_menu_row(
    item: ContextMenuItem,
    ui_scale: f32,
    palette: &ThemePalette,
    cx: &mut Context<'_, HistoryPanel>,
) -> AnyElement {
    let (base_bg, hover_bg, icon_fg, text_fg, weight, keycap_bg) = match item.style {
        ContextMenuItemStyle::PrimaryDefault => (
            palette.accent_blue_soft,
            palette.bg_selected,
            palette.accent_blue,
            palette.accent_blue,
            ui_weight_bold(),
            palette.bg_selected_keycap,
        ),
        ContextMenuItemStyle::Standard => (
            gpui_kit::transparent_black(),
            palette.bg_hover,
            palette.text_secondary,
            palette.text_primary,
            FontWeight::MEDIUM,
            palette.bg_surface,
        ),
        ContextMenuItemStyle::Danger => (
            palette.accent_red_soft.opacity(0.78),
            palette.accent_red_soft,
            palette.accent_red,
            palette.accent_red,
            ui_weight_bold(),
            palette.bg_surface,
        ),
    };

    let action = item.action;
    let on_row_click: MenuRowClickHandler = Box::new(cx.listener(move |this, _, win, cx| {
        this.execute_context_menu_action(action.clone(), win, cx);
    }));

    let right_accessory: Option<AnyElement> = if let Some(pin_id) = item.inline_pin_reorder_for {
        let mk_reorder_chip = |chip_id: &'static str,
                               symbol: &'static str,
                               dir: PinMoveDirection,
                               cx: &mut Context<'_, HistoryPanel>| {
            div()
                .id(chip_id)
                .cursor_pointer()
                .px(px(spx(ui_scale, 5.0)))
                .py(px(spx(ui_scale, 2.0)))
                .rounded(px(spx(ui_scale, 5.0)))
                .bg(palette.bg_surface)
                .hover(|s| {
                    s.bg(palette.accent_blue_soft)
                        .text_color(palette.accent_blue)
                })
                .font_family(inter_font_family())
                .text_size(px(spx(ui_scale, 9.0)))
                .line_height(px(spx(ui_scale, 11.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_secondary)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, win, cx| {
                    cx.stop_propagation();
                    this.execute_context_menu_action(
                        ContextMenuAction::ClipMovePinned {
                            id: pin_id,
                            direction: dir,
                        },
                        win,
                        cx,
                    );
                }))
                .child(symbol)
        };
        Some(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 3.0)))
                .child(mk_reorder_chip("ctx-pin-up", "↑", PinMoveDirection::Up, cx))
                .child(mk_reorder_chip(
                    "ctx-pin-down",
                    "↓",
                    PinMoveDirection::Down,
                    cx,
                ))
                .child(mk_reorder_chip(
                    "ctx-pin-first",
                    "⤒",
                    PinMoveDirection::Top,
                    cx,
                ))
                .into_any_element(),
        )
    } else {
        item.shortcut.map(|sc| {
            div()
                .flex_shrink_0()
                .px(px(spx(ui_scale, 4.5)))
                .py(px(spx(ui_scale, 1.0)))
                .rounded(px(spx(ui_scale, 4.0)))
                .bg(keycap_bg)
                .font_family(inter_font_family())
                .text_size(px(spx(ui_scale, 8.5)))
                .line_height(px(spx(ui_scale, 11.0)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_muted)
                .child(sc)
                .into_any_element()
        })
    };

    div()
        .id(item.id)
        .cursor_pointer()
        .w_full()
        .h(px(spx(ui_scale, CONTEXT_MENU_ITEM_H)))
        .px(px(spx(ui_scale, 8.0)))
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(base_bg)
        .hover(move |s| s.bg(hover_bg))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 6.0)))
        .on_click(on_row_click)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 7.0)))
                .child(render_menu_icon(item.icon, spx(ui_scale, 12.5), icon_fg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(spx(ui_scale, 10.5)))
                        .line_height(px(spx(ui_scale, 14.0)))
                        .font_weight(weight)
                        .text_color(text_fg)
                        .truncate()
                        .child(item.label),
                ),
        )
        .when_some(right_accessory, |el, node| el.child(node))
        .into_any_element()
}

fn render_clean_paste_block(
    id: ClipItemId,
    ui_scale: f32,
    palette: &ThemePalette,
    cx: &mut Context<'_, HistoryPanel>,
) -> AnyElement {
    let zh = is_zh_locale();
    let title = if zh {
        "文本清洗直贴（单点即生效）"
    } else {
        "Clean & Paste (One-Click)"
    };
    let chips: [(&'static str, &str, TextCleanTransform); 4] = if zh {
        [
            ("ctx-clean-trim", "去空白", TextCleanTransform::Trim),
            (
                "ctx-clean-single-line",
                "合并单行",
                TextCleanTransform::SingleLine,
            ),
            ("ctx-clean-lower", "转小写", TextCleanTransform::Lowercase),
            ("ctx-clean-upper", "转大写", TextCleanTransform::Uppercase),
        ]
    } else {
        [
            ("ctx-clean-trim", "Trim", TextCleanTransform::Trim),
            (
                "ctx-clean-single-line",
                "1-Line",
                TextCleanTransform::SingleLine,
            ),
            ("ctx-clean-lower", "lower", TextCleanTransform::Lowercase),
            ("ctx-clean-upper", "UPPER", TextCleanTransform::Uppercase),
        ]
    };

    let mut chip_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, 4.0)));

    for (btn_id, label, mode) in chips {
        chip_row = chip_row.child(
            div()
                .id(btn_id)
                .cursor_pointer()
                .flex_1()
                .h(px(spx(ui_scale, 20.0)))
                .rounded(px(spx(ui_scale, 6.0)))
                .bg(palette.bg_subcard)
                .hover(|s| {
                    s.bg(palette.accent_blue_soft)
                        .text_color(palette.accent_blue)
                })
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(spx(ui_scale, 9.0)))
                .line_height(px(spx(ui_scale, 12.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .on_click(cx.listener(move |this, _, win, cx| {
                    this.execute_context_menu_action(
                        ContextMenuAction::ClipCleanPaste { id, mode },
                        win,
                        cx,
                    );
                }))
                .child(label.to_owned()),
        );
    }

    div()
        .w_full()
        .h(px(spx(ui_scale, CONTEXT_MENU_CLEAN_BLOCK_H)))
        .rounded(px(spx(ui_scale, 9.0)))
        .bg(palette.bg_surface)
        .py(px(spx(ui_scale, 6.0)))
        .px(px(spx(ui_scale, 7.0)))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(spx(ui_scale, 5.0)))
        .child(
            div()
                .text_size(px(spx(ui_scale, 9.0)))
                .line_height(px(spx(ui_scale, 12.0)))
                .font_weight(ui_weight_bold())
                .text_color(palette.text_muted)
                .truncate()
                .child(title),
        )
        .child(chip_row)
        .into_any_element()
}

pub(super) fn build_context_menu(row: &RowEntry) -> BuiltContextMenu {
    let zh = is_zh_locale();
    match row {
        RowEntry::Clip(summary) => {
            let id = summary.id;
            let ocr_text = summary.ocr_text.trim();
            let is_text = matches!(summary.kind, ClipKind::Text | ClipKind::RichText);

            let mut paste_group = vec![ContextMenuItem {
                id: "ctx-paste",
                icon: ContextMenuIcon::App(AppIcon::Paste),
                label: crate::t!("footer.key_paste").to_string(),
                shortcut: Some("↵".to_owned()),
                style: ContextMenuItemStyle::PrimaryDefault,
                inline_pin_reorder_for: None,
                action: ContextMenuAction::ClipPaste { id, plain: false },
            }];
            if is_text {
                paste_group.push(ContextMenuItem {
                    id: "ctx-paste-plain",
                    icon: ContextMenuIcon::App(AppIcon::Text),
                    label: crate::t!("context_menu.paste_plain").to_string(),
                    shortcut: Some("⇧↵".to_owned()),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipPaste { id, plain: true },
                });
            }
            paste_group.push(ContextMenuItem {
                id: "ctx-copy-only",
                icon: ContextMenuIcon::App(AppIcon::Copy),
                label: crate::t!("context_menu.copy_only").to_string(),
                shortcut: Some(mod_key("C")),
                style: ContextMenuItemStyle::Standard,
                inline_pin_reorder_for: None,
                action: ContextMenuAction::ClipCopyOnly(id),
            });
            if summary.kind == ClipKind::Files {
                paste_group.push(ContextMenuItem {
                    id: "ctx-copy-paths",
                    icon: ContextMenuIcon::Kit(KitIcon::Folder),
                    label: crate::t!("context_menu.copy_file_paths").to_string(),
                    shortcut: None,
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipCopyFilePaths(id),
                });
            }

            let mut manage_group = vec![
                ContextMenuItem {
                    id: "ctx-pin-screen",
                    icon: ContextMenuIcon::App(AppIcon::PinScreen),
                    label: crate::t!("context_menu.pin_to_screen").to_string(),
                    shortcut: Some(mod_key("P")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipPinToScreen(id),
                },
                ContextMenuItem {
                    id: "ctx-top-pin",
                    icon: ContextMenuIcon::Kit(KitIcon::Pin),
                    label: if summary.is_top_pinned() {
                        if zh {
                            "已固定顶部 · 排序".to_owned()
                        } else {
                            "Pinned · Reorder".to_owned()
                        }
                    } else {
                        crate::t!("context_menu.pin_top").to_string()
                    },
                    shortcut: (!summary.is_top_pinned()).then(|| mod_key("T")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: summary.is_top_pinned().then_some(id),
                    action: ContextMenuAction::ClipToggleTopPin {
                        id,
                        is_top_pinned: summary.is_top_pinned(),
                    },
                },
                ContextMenuItem {
                    id: "ctx-favorite",
                    icon: ContextMenuIcon::Kit(if summary.is_pinned {
                        KitIcon::StarFill
                    } else {
                        KitIcon::Star
                    }),
                    label: if summary.is_pinned {
                        crate::t!("context_menu.unfavorite").to_string()
                    } else {
                        crate::t!("context_menu.favorite").to_string()
                    },
                    shortcut: Some(mod_key("S")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipToggleFavorite(id),
                },
            ];
            if !ocr_text.is_empty() {
                manage_group.push(ContextMenuItem {
                    id: "ctx-copy-ocr",
                    icon: ContextMenuIcon::Kit(KitIcon::ScanText),
                    label: crate::t!("context_menu.copy_ocr").to_string(),
                    shortcut: Some(mod_key("O")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipCopyOcr(ocr_text.to_owned()),
                });
            }

            let mut edit_group = Vec::with_capacity(2);
            if is_text {
                edit_group.push(ContextMenuItem {
                    id: "ctx-edit-content",
                    icon: ContextMenuIcon::App(AppIcon::Edit),
                    label: crate::t!("context_menu.edit_content").to_string(),
                    shortcut: Some(mod_key("E")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipEditContent,
                });
            } else {
                edit_group.push(ContextMenuItem {
                    id: "ctx-alias",
                    icon: ContextMenuIcon::App(AppIcon::Edit),
                    label: crate::t!("context_menu.edit_alias").to_string(),
                    shortcut: Some("F2".to_owned()),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::ClipEditAlias,
                });
            }
            edit_group.push(ContextMenuItem {
                id: "ctx-group",
                icon: ContextMenuIcon::Kit(KitIcon::Folder),
                label: if is_text {
                    if zh {
                        "编辑备注 / 分配分组…".to_owned()
                    } else {
                        "Edit Note & Group…".to_owned()
                    }
                } else {
                    format!("{}…", crate::t!("context_menu.assign_group"))
                },
                shortcut: Some(mod_key("G")),
                style: ContextMenuItemStyle::Standard,
                inline_pin_reorder_for: None,
                action: ContextMenuAction::ClipAssignGroup,
            });

            let mut sections = vec![ContextMenuSection::Group(paste_group)];
            if is_text {
                sections.push(ContextMenuSection::CleanPasteBlock { id });
            }
            sections.push(ContextMenuSection::Group(manage_group));
            sections.push(ContextMenuSection::Group(edit_group));
            sections.push(ContextMenuSection::DangerItem(Box::new(ContextMenuItem {
                id: "ctx-del",
                icon: ContextMenuIcon::Kit(KitIcon::Trash),
                label: crate::t!("context_menu.delete").to_string(),
                shortcut: Some("Del".to_owned()),
                style: ContextMenuItemStyle::Danger,
                inline_pin_reorder_for: None,
                action: ContextMenuAction::ClipDelete(id),
            })));

            BuiltContextMenu {
                base_width: HISTORY_CONTEXT_MENU_WIDTH,
                section_gap: CONTEXT_MENU_SECTION_GAP,
                sections,
            }
        }
        RowEntry::Vault(entry) => {
            let header = if zh {
                "账号凭证右键菜单".to_owned()
            } else {
                "Credential Actions".to_owned()
            };
            let del_label = if zh {
                "删除凭证".to_owned()
            } else {
                crate::t!("context_menu.delete").to_string()
            };
            let main_group = vec![
                ContextMenuItem {
                    id: "ctx-v-autofill",
                    icon: ContextMenuIcon::App(AppIcon::Bolt),
                    label: crate::t!("context_menu.autofill").to_string(),
                    shortcut: Some("↵".to_owned()),
                    style: ContextMenuItemStyle::PrimaryDefault,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::VaultAutofill {
                        id: entry.id,
                        action: AutofillAction::FullSequence,
                    },
                },
                ContextMenuItem {
                    id: "ctx-v-user",
                    icon: ContextMenuIcon::Kit(KitIcon::User),
                    label: crate::t!("context_menu.paste_user").to_string(),
                    shortcut: Some(mod_key("U")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::VaultAutofill {
                        id: entry.id,
                        action: AutofillAction::UsernameOnly,
                    },
                },
                ContextMenuItem {
                    id: "ctx-v-pass",
                    icon: ContextMenuIcon::App(AppIcon::Key),
                    label: crate::t!("context_menu.paste_pass").to_string(),
                    shortcut: Some("⇧↵".to_owned()),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::VaultAutofill {
                        id: entry.id,
                        action: AutofillAction::PasswordOnly,
                    },
                },
                ContextMenuItem {
                    id: "ctx-v-edit",
                    icon: ContextMenuIcon::App(AppIcon::Edit),
                    label: crate::t!("context_menu.edit_vault").to_string(),
                    shortcut: Some(mod_key("E")),
                    style: ContextMenuItemStyle::Standard,
                    inline_pin_reorder_for: None,
                    action: ContextMenuAction::VaultEdit(entry.clone()),
                },
            ];

            BuiltContextMenu {
                base_width: VAULT_CONTEXT_MENU_WIDTH,
                section_gap: VAULT_MENU_SECTION_GAP,
                sections: vec![
                    ContextMenuSection::Header(header),
                    ContextMenuSection::Group(main_group),
                    ContextMenuSection::DangerItem(Box::new(ContextMenuItem {
                        id: "ctx-v-del",
                        icon: ContextMenuIcon::Kit(KitIcon::Trash),
                        label: del_label,
                        shortcut: Some("Del".to_owned()),
                        style: ContextMenuItemStyle::Danger,
                        inline_pin_reorder_for: None,
                        action: ContextMenuAction::VaultDelete(entry.id),
                    })),
                ],
            }
        }
    }
}

pub(super) fn compute_context_menu_height(menu: &BuiltContextMenu, ui_scale: f32) -> f32 {
    let outer_pad = spx(ui_scale, CONTEXT_MENU_OUTER_PAD) * 2.0;
    if menu.sections.is_empty() {
        return outer_pad;
    }
    let group_pad = spx(ui_scale, CONTEXT_MENU_GROUP_PAD) * 2.0;
    let item_h = spx(ui_scale, CONTEXT_MENU_ITEM_H);
    let item_gap = spx(ui_scale, CONTEXT_MENU_ITEM_GAP);
    let sec_gap = spx(ui_scale, menu.section_gap);

    let sections_h: f32 = menu
        .sections
        .iter()
        .map(|sec| match sec {
            ContextMenuSection::Header(_) => spx(ui_scale, VAULT_MENU_HEADER_H),
            ContextMenuSection::Group(items) => {
                if items.is_empty() {
                    0.0
                } else {
                    group_pad
                        + items.len() as f32 * item_h
                        + items.len().saturating_sub(1) as f32 * item_gap
                }
            }
            ContextMenuSection::CleanPasteBlock { .. } => spx(ui_scale, CONTEXT_MENU_CLEAN_BLOCK_H),
            ContextMenuSection::DangerItem(_) => item_h,
        })
        .sum();

    outer_pad + sections_h + menu.sections.len().saturating_sub(1) as f32 * sec_gap
}

pub(super) fn compute_context_menu_layout(
    menu: &BuiltContextMenu,
    ui_scale: f32,
    raw_x: f32,
    raw_y: f32,
    win_w: f32,
    win_h: f32,
) -> ContextMenuLayout {
    let margin = spx(ui_scale, CONTEXT_MENU_MARGIN);
    let width = spx(ui_scale, menu.base_width).min((win_w - margin * 2.0).max(160.0));
    let height = compute_context_menu_height(menu, ui_scale);
    let max_left = (win_w - width - margin).max(margin);
    let max_top = (win_h - height - margin).max(margin);
    let left = raw_x.clamp(margin, max_left);
    let flipped_upward = raw_y + height + margin > win_h;
    let preferred_top = if flipped_upward {
        raw_y - height
    } else {
        raw_y
    };
    let top = preferred_top.clamp(margin, max_top);
    ContextMenuLayout {
        left,
        top,
        width,
        height,
        flipped_upward,
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::{
        ClipRowMeta, LayoutSpec, SmartSubtype, VaultCategory, VaultEntryId, VaultRowMeta,
    };

    use super::*;

    fn sample_clip_summary(kind: ClipKind, ocr_text: &str, pinned_top: bool) -> Box<ClipRowMeta> {
        Box::new(ClipRowMeta {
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
            pin_order: pinned_top.then_some(1),
            group_id: None,
            use_count: 1,
            byte_size: 5,
            meta_json: String::new(),
            created_at_ms: 1_700_000_000_000,
            updated_at_ms: 1_700_000_000_000,
            sync_uuid: String::new(),
            derived_text: None,
            has_native_formats: false,
            tags: Vec::new(),
            match_snippet: None,
        })
    }

    fn sample_vault_row() -> VaultRowMeta {
        VaultRowMeta {
            id: VaultEntryId(7),
            title: "GitHub".to_owned(),
            username: "alice".to_owned(),
            login_url: "https://github.com/login".to_owned(),
            category: VaultCategory::Work,
            has_totp: true,
            note: String::new(),
            auto_submit: true,
            pinyin_index: String::new(),
            updated_at_ms: 1_700_000_000_000,
        }
    }

    fn has_item_id(menu: &BuiltContextMenu, target: &str) -> bool {
        menu.sections.iter().any(|sec| match sec {
            ContextMenuSection::Group(items) => items.iter().any(|it| it.id == target),
            ContextMenuSection::DangerItem(it) => it.id == target,
            _ => false,
        })
    }

    #[test]
    fn context_menu_entries_match_grouped_history_and_vault_specs() {
        let img_menu = build_context_menu(&RowEntry::Clip(sample_clip_summary(
            ClipKind::Image,
            "",
            false,
        )));
        assert_eq!(img_menu.base_width, 262.0);
        // Image menu intelligently omits plain-text paste and text-clean strip.
        assert!(!has_item_id(&img_menu, "ctx-paste-plain"));
        assert!(
            !img_menu
                .sections
                .iter()
                .any(|s| matches!(s, ContextMenuSection::CleanPasteBlock { .. }))
        );

        let file_menu = build_context_menu(&RowEntry::Clip(sample_clip_summary(
            ClipKind::Files,
            "",
            false,
        )));
        assert!(has_item_id(&file_menu, "ctx-copy-paths"));
        assert!(!has_item_id(&file_menu, "ctx-paste-plain"));

        let text_menu = build_context_menu(&RowEntry::Clip(sample_clip_summary(
            ClipKind::Text,
            "ocr snippet",
            true,
        )));
        assert!(
            text_menu
                .sections
                .iter()
                .any(|s| matches!(s, ContextMenuSection::CleanPasteBlock { .. }))
        );
        assert!(has_item_id(&text_menu, "ctx-edit-content"));
        assert!(has_item_id(&text_menu, "ctx-copy-ocr"));
        // Top-pinned item attaches inline reorder chips directly onto `ctx-top-pin`.
        let top_pin_has_reorder = text_menu.sections.iter().any(|sec| match sec {
            ContextMenuSection::Group(items) => items.iter().any(|it| {
                it.id == "ctx-top-pin" && it.inline_pin_reorder_for == Some(ClipItemId(1))
            }),
            _ => false,
        });
        assert!(top_pin_has_reorder);

        let vault_menu = build_context_menu(&RowEntry::Vault(sample_vault_row()));
        assert_eq!(vault_menu.base_width, 206.0);
        assert!(has_item_id(&vault_menu, "ctx-v-autofill"));
        assert!(has_item_id(&vault_menu, "ctx-v-del"));
    }

    #[test]
    fn context_menu_bottom_click_flips_upward_without_clipping_delete_item() {
        let menu = build_context_menu(&RowEntry::Clip(sample_clip_summary(
            ClipKind::Text,
            "ocr text",
            false,
        )));
        let layout = compute_context_menu_layout(
            &menu,
            1.0,
            260.0,
            390.0,
            LayoutSpec::WINDOW_SLIM_WIDTH,
            LayoutSpec::WINDOW_HEIGHT,
        );
        assert!(layout.flipped_upward);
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
            &menu,
            1.0,
            80.0,
            24.0,
            LayoutSpec::WINDOW_DUAL_WIDTH,
            LayoutSpec::WINDOW_HEIGHT,
        );
        assert!(!upper.flipped_upward);
        assert_eq!(upper.top, 24.0);
        assert_eq!(upper.left, 80.0);
    }
}
