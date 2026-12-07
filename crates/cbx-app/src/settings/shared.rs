//! Shared borderless settings control primitives, option cards, removable rule chips,
//! and inline input helpers.

pub(super) use cbx_ui_primitives::{
    CloseCallback, SegmentClickHandler, clean_segment_bar, clean_toggle_row,
    clean_toggle_row_stateful, lang_pill, next_cycle, section_header, soft_group, spx,
    toggle_switch,
};

use cbx_ui_primitives::{ThemePalette, input_shield, mono_font_family, was_blind_drag_consumed};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, Entity, FontWeight, Hsla, SharedString, Window, div, px,
};

use crate::platform_bridge::ui_weight_bold;

pub(super) fn header_action_link(
    id: &'static str,
    label: String,
    color: Hsla,
    hover_color: Option<Hsla>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .text_size(px(10.0))
        .line_height(px(13.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .when_some(hover_color, |el, hc| el.hover(move |s| s.text_color(hc)))
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}

pub(super) fn inline_add_box(
    shield_id: &'static str,
    input: &Entity<InputState>,
    right_btn: AnyElement,
    palette: &ThemePalette,
) -> Div {
    div()
        .w_full()
        .rounded(px(8.0))
        .bg(palette.bg_surface)
        .p(px(8.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(px(24.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_window)
                        .px(px(8.0))
                        .flex()
                        .items_center()
                        .child(input_shield(
                            shield_id,
                            Input::new(input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(10.0))
                                .into_any_element(),
                        )),
                )
                .child(right_btn),
        )
}

pub(super) fn passphrase_input_box(
    shield_id: &'static str,
    input: &Entity<InputState>,
    palette: &ThemePalette,
) -> Div {
    div()
        .h(px(28.0))
        .rounded(px(6.0))
        .bg(palette.bg_surface)
        .px(px(9.0))
        .flex()
        .items_center()
        .child(input_shield(
            shield_id,
            Input::new(input)
                .appearance(false)
                .bordered(false)
                .focus_bordered(false)
                .text_size(px(11.0))
                .into_any_element(),
        ))
}

pub(super) fn removable_chip(
    id: SharedString,
    label: String,
    mono: bool,
    font_px: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .px(px(9.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(palette.bg_surface)
        .hover(|s| s.bg(palette.bg_hover))
        .when(mono, |el| el.font_family(mono_font_family()))
        .text_size(px(font_px))
        .line_height(px(13.0))
        .text_color(palette.text_primary)
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}

pub(super) fn policy_option_card(
    id: &'static str,
    title: &str,
    subtitle: &str,
    active: bool,
    disabled: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let title_fg = if disabled {
        palette.text_muted
    } else if active {
        palette.accent_blue
    } else {
        palette.text_primary
    };
    let title_weight = if active {
        ui_weight_bold()
    } else {
        FontWeight::MEDIUM
    };

    div()
        .id(id)
        .when(!disabled, |el| el.cursor_pointer())
        .flex_1()
        .rounded(px(9.0))
        .bg(if active {
            palette.bg_selected
        } else {
            palette.bg_window
        })
        .when(!disabled && !active, |el| {
            el.hover(|s| s.bg(palette.bg_hover))
        })
        .when(disabled, |el| el.opacity(0.55))
        .px(px(10.0))
        .py(px(9.0))
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(11.0))
                .line_height(px(14.0))
                .font_weight(title_weight)
                .text_color(title_fg)
                .truncate()
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(9.5))
                .line_height(px(13.0))
                .text_color(palette.text_muted)
                .truncate()
                .child(subtitle.to_owned()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spx_rounds_to_half_pixel_grid() {
        assert_eq!(spx(1.0, 12.0), 12.0);
        assert_eq!(spx(1.15, 13.0), 15.0);
        assert_eq!(spx(1.25, 13.0), 16.5);
        assert_eq!(spx(0.9, 11.0), 10.0);
    }

    #[test]
    fn next_cycle_wraps_and_handles_missing_or_empty() {
        const OPTS: &[u32] = &[7, 30, 90, 365, 0];
        assert_eq!(next_cycle(OPTS, 7), 30);
        assert_eq!(next_cycle(OPTS, 365), 0);
        assert_eq!(next_cycle(OPTS, 0), 7);
        assert_eq!(next_cycle(OPTS, 999), 7);
        assert_eq!(next_cycle(&[], 42_u32), 42);
    }
}
