//! Left-side virtualized vault row renderer consuming password-free [`VaultRowMeta`]
//! projections, deterministic monogram badge coloring, and shared vault micro-widgets.

use std::rc::Rc;

use cbx_model::{LayoutSpec, VaultRowMeta};
use cbx_ui_primitives::{
    ThemePalette, input_shield, is_blind_dragging, mono_font_family, reset_blind_drag_click_guard,
    spx, was_blind_drag_consumed,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, Hsla, MouseButton, SharedString, Window, div, px,
};

use super::{VaultRowActions, vault_title_monogram};

/// Picks a deterministic soft badge color pair from the entry title hash.
pub(super) fn vault_badge_colors(title: &str, palette: &ThemePalette) -> (Hsla, Hsla) {
    let hash = title.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as usize)
    });
    match hash % 4 {
        0 => (palette.accent_amber_soft, palette.accent_amber),
        1 => (palette.accent_blue_soft, palette.accent_blue),
        2 => (palette.accent_purple_soft, palette.accent_purple),
        _ => (palette.accent_green_soft, palette.accent_green),
    }
}

/// Renders a single vault credential row in the left list from password-free metadata.
pub fn render_vault_list_row(
    ix: usize,
    entry: &VaultRowMeta,
    is_active: bool,
    is_pointer_hovered: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    actions: VaultRowActions,
) -> AnyElement {
    let row_stride =
        (LayoutSpec::LIST_ROW_HEIGHT * ui_scale).round() + (4.0 * ui_scale).round().max(3.0);
    let row_bg = if is_active {
        palette.bg_selected
    } else if is_pointer_hovered {
        palette.bg_hover
    } else {
        gpui_kit::transparent_black()
    };

    let subtitle = if entry.auto_submit {
        format!("{} · 回车", entry.username)
    } else {
        entry.username.clone()
    };

    let monogram = vault_title_monogram(&entry.title);
    let (badge_bg, badge_fg) = vault_badge_colors(&entry.title, palette);

    let on_activate = Rc::clone(&actions.on_activate);
    let on_hover = Rc::clone(&actions.on_hover);
    let on_ctx = Rc::clone(&actions.on_context_menu);
    let _ = &actions.on_quick_delete;

    div()
        .id(SharedString::from(format!("vault-row-{}", entry.id.0)))
        .w_full()
        .h(px(row_stride))
        .pb(px(2.0))
        .on_hover(move |hovered, _, cx| {
            if !is_blind_dragging() {
                on_hover(ix, *hovered, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_activate(ix, cx);
            }
        })
        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
            cx.stop_propagation();
            on_ctx(ix, ev.position, cx);
        })
        .child(
            div()
                .size_full()
                .rounded(px(9.0))
                .bg(row_bg)
                .px(px(9.0))
                .py(px(6.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(9.0))
                .child(
                    div()
                        .size(px(26.0))
                        .rounded(px(7.0))
                        .bg(badge_bg)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(badge_fg)
                        .child(monogram),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(spx(ui_scale, 12.0)))
                                .line_height(px(spx(ui_scale, 15.5)))
                                .font_weight(if is_active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(entry.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(spx(ui_scale, 10.0)))
                                .line_height(px(spx(ui_scale, 13.0)))
                                .text_color(palette.text_muted)
                                .truncate()
                                .child(subtitle),
                        ),
                )
                .when(is_active, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_blue)
                            .child(crate::t!("footer.autofill").into_owned()),
                    )
                })
                .when(!is_active && ix < 9, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .font_family(mono_font_family())
                            .text_size(px(9.5))
                            .line_height(px(12.0))
                            .text_color(palette.text_muted)
                            .child(format!("^{}", ix + 1)),
                    )
                }),
        )
        .into_any_element()
}

pub(super) fn editor_field_row(
    label: &str,
    input: &Entity<InputState>,
    right_slot: Option<AnyElement>,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .h(px(34.0))
        .rounded(px(8.0))
        .bg(palette.bg_code)
        .pl(px(10.0))
        .pr(px(8.0))
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .w(px(36.0))
                .flex_shrink_0()
                .text_size(px(10.0))
                .line_height(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child(label.to_owned()),
        )
        .child(
            div().flex_1().min_w_0().child(input_shield(
                SharedString::from(format!("vault-field-{label}")),
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .focus_bordered(false)
                    .into_any_element(),
            )),
        )
        .when_some(right_slot, |el, slot| el.child(slot))
        .into_any_element()
}

pub(super) fn mini_toggle(on: bool, palette: &ThemePalette) -> AnyElement {
    div()
        .w(px(28.0))
        .h(px(16.0))
        .rounded(px(999.0))
        .bg(if on {
            palette.accent_blue
        } else {
            palette.bg_elevated
        })
        .p(px(2.0))
        .flex()
        .items_center()
        .when(on, |el| el.justify_end())
        .when(!on, |el| el.justify_start())
        .child(
            div()
                .size(px(12.0))
                .rounded(px(999.0))
                .bg(gpui_kit::rgb(0xFFFFFF)),
        )
        .into_any_element()
}

pub(super) fn step_chip(label: &'static str, mono: bool, bg: Hsla, fg: Hsla) -> AnyElement {
    div()
        .px(px(7.0))
        .py(px(2.5))
        .rounded(px(5.0))
        .bg(bg)
        .when(mono, |el| el.font_family(mono_font_family()))
        .text_size(px(if mono { 9.0 } else { 10.0 }))
        .line_height(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(label)
        .into_any_element()
}

pub(super) fn step_arrow(palette: &ThemePalette) -> AnyElement {
    div()
        .font_family(mono_font_family())
        .text_size(px(10.0))
        .text_color(palette.text_muted)
        .child("→")
        .into_any_element()
}

pub(super) fn small_pill(
    id: &'static str,
    label: String,
    fg: Hsla,
    palette: &ThemePalette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let idle_bg = palette.bg_surface;
    let hover_bg = palette.bg_hover;
    div()
        .id(id)
        .cursor_pointer()
        .flex_shrink_0()
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(idle_bg)
        .hover(move |s| s.bg(hover_bg))
        .text_size(px(10.0))
        .line_height(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_click(move |_, window, cx| {
            if !was_blind_drag_consumed() {
                on_click(window, cx);
            }
        })
        .child(label)
        .into_any_element()
}

pub(super) fn mono_value_label(
    text: String,
    size_px: f32,
    bold: bool,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .font_family(mono_font_family())
        .text_size(px(size_px))
        .line_height(px(15.0))
        .font_weight(if bold {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(palette.text_primary)
        .truncate()
        .child(text)
        .into_any_element()
}

pub(super) fn detail_field_well_row(
    label: &'static str,
    gap_px: f32,
    value_el: AnyElement,
    actions: Vec<AnyElement>,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .h(px(34.0))
        .rounded(px(7.0))
        .bg(palette.bg_elevated)
        .pl(px(10.0))
        .pr(px(7.0))
        .flex()
        .items_center()
        .gap(px(gap_px))
        .child(
            div()
                .w(px(30.0))
                .flex_shrink_0()
                .text_size(px(10.0))
                .line_height(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(value_el)
        .children(actions)
        .into_any_element()
}

pub(super) fn footer_link(
    id: &'static str,
    label: String,
    palette: &ThemePalette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let hbg = palette.bg_elevated;
    let hfg = palette.text_primary;
    div()
        .id(id)
        .cursor_pointer()
        .px(px(7.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .hover(move |s| s.bg(hbg).text_color(hfg))
        .text_size(px(11.0))
        .line_height(px(14.0))
        .text_color(palette.text_muted)
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(label)
        .into_any_element()
}

pub(super) fn footer_danger_link(
    id: &'static str,
    label: String,
    confirm: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let hbg = palette.bg_elevated;
    let hfg = palette.accent_red;
    let bg = if confirm {
        hbg
    } else {
        gpui_kit::transparent_black()
    };
    let fg = if confirm { hfg } else { palette.text_muted };
    let weight = if confirm {
        FontWeight::MEDIUM
    } else {
        FontWeight::NORMAL
    };
    div()
        .id(id)
        .cursor_pointer()
        .px(px(7.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(bg)
        .hover(move |s| s.bg(hbg).text_color(hfg))
        .text_size(px(11.0))
        .line_height(px(14.0))
        .font_weight(weight)
        .text_color(fg)
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(label)
        .into_any_element()
}

pub(super) fn inline_field_pill(
    id: &'static str,
    label: String,
    accent: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (px_h, bg, fg, weight) = if accent {
        (
            7.0,
            palette.accent_blue_soft,
            palette.accent_blue,
            FontWeight::MEDIUM,
        )
    } else {
        (
            6.0,
            palette.bg_elevated,
            palette.text_muted,
            FontWeight::NORMAL,
        )
    };
    let hbg = palette.bg_hover;
    div()
        .id(id)
        .cursor_pointer()
        .px(px(px_h))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(bg)
        .hover(move |s| s.bg(hbg))
        .text_size(px(9.0))
        .line_height(px(12.0))
        .font_weight(weight)
        .text_color(fg)
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(label)
        .into_any_element()
}

pub(super) fn editor_footer_btn(
    id: &'static str,
    label: String,
    primary: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (px_h, bg, fg, weight, hover_bg) = if primary {
        (
            13.0,
            palette.accent_blue,
            palette.accent_on_primary,
            FontWeight::MEDIUM,
            None,
        )
    } else {
        (
            11.0,
            palette.bg_elevated,
            palette.text_secondary,
            FontWeight::NORMAL,
            Some(palette.bg_hover),
        )
    };
    div()
        .id(id)
        .cursor_pointer()
        .px(px(px_h))
        .py(px(5.0))
        .rounded(px(7.0))
        .bg(bg)
        .when_some(hover_bg, |el, hbg| el.hover(move |s| s.bg(hbg)))
        .text_size(px(11.0))
        .line_height(px(15.0))
        .font_weight(weight)
        .text_color(fg)
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(label)
        .into_any_element()
}
