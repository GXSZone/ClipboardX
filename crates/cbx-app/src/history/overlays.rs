//! Right-click context menu layout/overlay and floating group-filter popover for [`HistoryPanel`].

use cbx_model::{ClipItemId, ClipKind, FilterTab, PinMoveDirection, VaultEntryId, VaultRowMeta};
use cbx_platform::AutofillAction;
use cbx_ui_primitives::{KitIcon, ThemePalette, kit_icon};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, MouseButton, Pixels, Point,
    SharedString, Window, div, px,
};

use crate::platform_bridge::window_shadow_margin;

use super::{HistoryPanel, RowEntry};

pub(super) const CONTEXT_MENU_WIDTH: f32 = 176.0;
pub(super) const CONTEXT_MENU_MARGIN: f32 = 8.0;
pub(super) const CONTEXT_MENU_PAD_Y: f32 = 4.0;
pub(super) const CONTEXT_MENU_ITEM_H: f32 = 24.0;
pub(super) const CONTEXT_MENU_CLEAN_BAR_H: f32 = 52.0;
pub(super) const CONTEXT_MENU_ITEM_GAP: f32 = 2.0;

#[derive(Debug, Clone)]
pub(crate) struct ContextMenuState {
    pub(super) row_index: usize,
    pub(super) position: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContextMenuTone {
    Primary,
    AccentBlue,
    AccentPurple,
    Danger,
}

impl ContextMenuTone {
    pub(super) fn resolve(self, palette: &ThemePalette) -> Hsla {
        match self {
            Self::Primary => palette.text_primary,
            Self::AccentBlue => palette.accent_blue,
            Self::AccentPurple => palette.accent_purple,
            Self::Danger => palette.accent_red,
        }
    }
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
    pub(super) icon: KitIcon,
    pub(super) label: String,
    pub(super) tone: ContextMenuTone,
    pub(super) action: ContextMenuAction,
}

#[derive(Debug, Clone)]
pub(crate) enum ContextMenuEntry {
    Action(ContextMenuItem),
    CleanPasteBar { id: ClipItemId },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ContextMenuLayout {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) flipped_upward: bool,
}

impl HistoryPanel {
    /// Renders the floating group filter popover anchored under the filter strip.
    pub(super) fn render_group_popover_overlay(
        &self,
        slim_visual: bool,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if !self.group_popover_open || slim_visual || self.active_tab == FilterTab::Accounts {
            return None;
        }

        let dot_colors = [
            palette.accent_blue,
            palette.accent_purple,
            palette.accent_green,
            palette.accent_amber,
            palette.text_muted,
        ];

        let mut card = div()
            .id("group-popover-card")
            .occlude()
            .absolute()
            .right(px(28.0))
            .top(px(68.0))
            .w(px(172.0))
            .rounded(px(10.0))
            .bg(palette.bg_surface)
            .shadow(palette.window_shadows())
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child({
                let active = self.active_group.is_none();
                div()
                    .id("group-pop-all")
                    .cursor_pointer()
                    .w_full()
                    .rounded(px(7.0))
                    .bg(if active {
                        palette.accent_blue_soft
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                    .px(px(8.0))
                    .py(px(5.0))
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
                            .child(crate::t!("groups.all").to_string()),
                    )
            });

        let mut scroll_list = div()
            .id("group-popover-scroll")
            .max_h(px(208.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0));

        for (idx, g) in self.groups.iter().enumerate() {
            let gid = g.id;
            let active = self.active_group == Some(gid);
            let dot_color = dot_colors[idx % dot_colors.len()];
            scroll_list = scroll_list.child(
                div()
                    .id(SharedString::from(format!("group-pop-{}", gid.0)))
                    .cursor_pointer()
                    .w_full()
                    .flex_shrink_0()
                    .rounded(px(7.0))
                    .bg(if active {
                        palette.accent_blue_soft
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                    .px(px(8.0))
                    .py(px(5.0))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_group = Some(gid);
                        this.group_popover_open = false;
                        this.refresh_items(cx);
                    }))
                    .child(div().size(px(6.0)).rounded(px(999.0)).bg(dot_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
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
                            .truncate()
                            .child(g.name.clone()),
                    ),
            );
        }

        if self.groups.is_empty() {
            scroll_list = scroll_list.child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .text_size(px(10.0))
                    .text_color(palette.text_muted)
                    .child(crate::t!("groups.empty").to_string()),
            );
        }

        card = card.child(scroll_list);

        card = card.child(
            div()
                .id("group-pop-new")
                .cursor_pointer()
                .mt(px(3.0))
                .w_full()
                .rounded(px(7.0))
                .bg(palette.bg_elevated)
                .hover(|s| s.bg(palette.bg_hover))
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.0))
                .line_height(px(14.0))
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

    /// Renders a borderless elevated context menu on right-click whose rendered entries, exact height,
    /// and bottom-edge upward flip coordinates all derive from a single `Vec<ContextMenuEntry>` list.
    pub(super) fn render_context_menu_overlay(
        &self,
        slim_visual: bool,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let menu_state = self.context_menu.as_ref()?;
        let row = self.rows.get(menu_state.row_index)?;
        let entries = build_context_menu_entries(row);
        if entries.is_empty() {
            return None;
        }

        let cfg = self.runtime.snapshot_config();
        let win_w = if slim_visual {
            cfg.scaled_slim_width()
        } else {
            cfg.scaled_dual_width()
        };
        let win_h = cfg.effective_window_height();

        let shadow_margin = window_shadow_margin();
        let raw_x: f32 = f32::from(menu_state.position.x) - shadow_margin;
        let raw_y: f32 = f32::from(menu_state.position.y) - shadow_margin;
        let layout = compute_context_menu_layout(&entries, raw_x, raw_y, win_w, win_h);

        let mut card = div()
            .id("context-menu-card")
            .occlude()
            .absolute()
            .left(px(layout.left))
            .top(px(layout.top))
            .w(px(layout.width))
            .rounded(px(9.0))
            .bg(palette.bg_surface)
            .shadow(palette.window_shadows())
            .p(px(CONTEXT_MENU_PAD_Y))
            .flex()
            .flex_col()
            .gap(px(CONTEXT_MENU_ITEM_GAP))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            });

        for entry in entries {
            match entry {
                ContextMenuEntry::Action(item) => {
                    let fg = item.tone.resolve(palette);
                    let action = item.action;
                    card = card.child(ctx_menu_item(
                        item.id,
                        item.icon,
                        &item.label,
                        fg,
                        palette,
                        cx.listener(move |this, _, win, cx| {
                            this.execute_context_menu_action(action.clone(), win, cx);
                        }),
                    ));
                }
                ContextMenuEntry::CleanPasteBar { id } => {
                    card = card.child(render_clean_paste_strip(id, palette, cx));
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

fn render_clean_paste_strip(
    id: ClipItemId,
    palette: &ThemePalette,
    cx: &mut Context<'_, HistoryPanel>,
) -> AnyElement {
    let make_btn = |btn_id: &'static str, label: String, mode: TextCleanTransform| {
        div()
            .id(btn_id)
            .cursor_pointer()
            .flex_1()
            .h(px(21.0))
            .rounded(px(5.0))
            .bg(palette.bg_elevated)
            .hover(|s| {
                s.bg(palette.accent_blue_soft)
                    .text_color(palette.accent_blue)
            })
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(9.5))
            .line_height(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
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
        .rounded(px(6.0))
        .bg(palette.bg_code)
        .px(px(5.0))
        .py(px(3.5))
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
                    crate::t!("context_menu.clean_trim").to_string(),
                    TextCleanTransform::Trim,
                ))
                .child(make_btn(
                    "ctx-clean-single-line",
                    crate::t!("context_menu.clean_single_line").to_string(),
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
                    crate::t!("context_menu.clean_lowercase").to_string(),
                    TextCleanTransform::Lowercase,
                ))
                .child(make_btn(
                    "ctx-clean-upper",
                    crate::t!("context_menu.clean_uppercase").to_string(),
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
                    icon: KitIcon::CornerDownLeft,
                    label: crate::t!("context_menu.paste").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipPaste { id, plain: false },
                }),
                ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-paste-plain",
                    icon: KitIcon::FileText,
                    label: crate::t!("context_menu.paste_plain").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipPaste { id, plain: true },
                }),
                ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-copy-only",
                    icon: KitIcon::Copy,
                    label: crate::t!("context_menu.copy_only").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipCopyOnly(id),
                }),
            ];
            if summary.kind == ClipKind::Files {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-copy-paths",
                    icon: KitIcon::Folder,
                    label: crate::t!("context_menu.copy_file_paths").to_string(),
                    tone: ContextMenuTone::AccentBlue,
                    action: ContextMenuAction::ClipCopyFilePaths(id),
                }));
            }
            if matches!(summary.kind, ClipKind::Text | ClipKind::RichText) {
                items.push(ContextMenuEntry::CleanPasteBar { id });
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-pin-screen",
                icon: KitIcon::Pin,
                label: crate::t!("context_menu.pin_to_screen").to_string(),
                tone: ContextMenuTone::AccentBlue,
                action: ContextMenuAction::ClipPinToScreen(id),
            }));
            if !ocr_text.is_empty() {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-copy-ocr",
                    icon: KitIcon::ScanText,
                    label: crate::t!("context_menu.copy_ocr").to_string(),
                    tone: ContextMenuTone::AccentPurple,
                    action: ContextMenuAction::ClipCopyOcr(ocr_text.to_owned()),
                }));
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-top-pin",
                icon: KitIcon::Pin,
                label: if summary.is_top_pinned() {
                    crate::t!("context_menu.unpin_top").to_string()
                } else {
                    crate::t!("context_menu.pin_top").to_string()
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
                    icon: KitIcon::ArrowUp,
                    label: crate::t!("context_menu.move_pin_up").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipMovePinned {
                        id,
                        direction: PinMoveDirection::Up,
                    },
                }));
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-pin-down",
                    icon: KitIcon::ArrowDown,
                    label: crate::t!("context_menu.move_pin_down").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipMovePinned {
                        id,
                        direction: PinMoveDirection::Down,
                    },
                }));
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-pin-first",
                    icon: KitIcon::ChevronsUp,
                    label: crate::t!("context_menu.move_pin_top").to_string(),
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
                    KitIcon::StarOff
                } else {
                    KitIcon::Star
                },
                label: if summary.is_pinned {
                    crate::t!("context_menu.unfavorite").to_string()
                } else {
                    crate::t!("context_menu.favorite").to_string()
                },
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::ClipToggleFavorite(id),
            }));
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-alias",
                icon: KitIcon::Pencil,
                label: crate::t!("context_menu.edit_alias").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::ClipEditAlias,
            }));
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-group",
                icon: KitIcon::Folder,
                label: crate::t!("context_menu.assign_group").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::ClipAssignGroup,
            }));
            if matches!(summary.kind, ClipKind::Text | ClipKind::RichText) {
                items.push(ContextMenuEntry::Action(ContextMenuItem {
                    id: "ctx-edit-content",
                    icon: KitIcon::FileCode,
                    label: crate::t!("context_menu.edit_content").to_string(),
                    tone: ContextMenuTone::Primary,
                    action: ContextMenuAction::ClipEditContent,
                }));
            }
            items.push(ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-del",
                icon: KitIcon::Trash,
                label: crate::t!("context_menu.delete").to_string(),
                tone: ContextMenuTone::Danger,
                action: ContextMenuAction::ClipDelete(id),
            }));
            items
        }
        RowEntry::Vault(entry) => vec![
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-autofill",
                icon: KitIcon::Zap,
                label: crate::t!("context_menu.autofill").to_string(),
                tone: ContextMenuTone::AccentBlue,
                action: ContextMenuAction::VaultAutofill {
                    id: entry.id,
                    action: AutofillAction::FullSequence,
                },
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-user",
                icon: KitIcon::User,
                label: crate::t!("context_menu.paste_user").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::VaultAutofill {
                    id: entry.id,
                    action: AutofillAction::UsernameOnly,
                },
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-pass",
                icon: KitIcon::KeyRound,
                label: crate::t!("context_menu.paste_pass").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::VaultAutofill {
                    id: entry.id,
                    action: AutofillAction::PasswordOnly,
                },
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-edit",
                icon: KitIcon::Pencil,
                label: crate::t!("context_menu.edit_vault").to_string(),
                tone: ContextMenuTone::Primary,
                action: ContextMenuAction::VaultEdit(entry.clone()),
            }),
            ContextMenuEntry::Action(ContextMenuItem {
                id: "ctx-v-del",
                icon: KitIcon::Trash,
                label: crate::t!("context_menu.delete").to_string(),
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

pub(super) fn compute_context_menu_layout(
    entries: &[ContextMenuEntry],
    raw_x: f32,
    raw_y: f32,
    win_w: f32,
    win_h: f32,
) -> ContextMenuLayout {
    let width = CONTEXT_MENU_WIDTH;
    let height = compute_context_menu_height(entries);
    let max_left = (win_w - width - CONTEXT_MENU_MARGIN).max(CONTEXT_MENU_MARGIN);
    let max_top = (win_h - height - CONTEXT_MENU_MARGIN).max(CONTEXT_MENU_MARGIN);
    let left = raw_x.clamp(CONTEXT_MENU_MARGIN, max_left);
    let flipped_upward = raw_y + height + CONTEXT_MENU_MARGIN > win_h;
    let preferred_top = if flipped_upward {
        raw_y - height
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
    icon: KitIcon,
    label: &str,
    fg: Hsla,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .w_full()
        .h(px(CONTEXT_MENU_ITEM_H))
        .px(px(8.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(palette.bg_hover))
        .flex()
        .items_center()
        .gap(px(7.0))
        .text_size(px(11.0))
        .line_height(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_click(on_click)
        .child(kit_icon(icon, 11.0, fg))
        .child(label.to_owned())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use cbx_model::{ClipRowMeta, LayoutSpec, SmartSubtype, VaultEntryId, VaultRowMeta};

    use super::*;

    fn sample_clip_summary(kind: ClipKind, ocr_text: &str) -> Box<ClipRowMeta> {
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
            pin_order: None,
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
            note: String::new(),
            auto_submit: true,
            pinyin_index: String::new(),
            updated_at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn context_menu_entries_include_file_paths_and_text_clean_strip() {
        let img_entries =
            build_context_menu_entries(&RowEntry::Clip(sample_clip_summary(ClipKind::Image, "")));
        assert_eq!(img_entries.len(), 9);
        assert_eq!(compute_context_menu_height(&img_entries), 240.0);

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
        // 11 standard items (24px each) + 1 clean bar (52px) + 11 gaps (2px) + 8px padding = 346px.
        assert_eq!(compute_context_menu_height(&text_entries), 346.0);

        let vault_entries = build_context_menu_entries(&RowEntry::Vault(sample_vault_row()));
        assert_eq!(vault_entries.len(), 5);
        assert_eq!(compute_context_menu_height(&vault_entries), 136.0);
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
        assert_eq!(layout.height, 346.0);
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
    }
}
