//! Shared borderless Bento helpers, two-column layout rows, pill buttons, removable chips,
//! and recessed input slots used across the nine-page settings center.

pub(super) use cbx_ui_primitives::{
    CloseCallback, SegmentClickHandler, SegmentedTrackSpec, bento_subcard, bento_switch_card,
    next_cycle, sec_head, segmented_track_bar, spx,
};

use cbx_model::{LayoutSpec, Locale};
use cbx_ui_primitives::{
    ThemePalette, input_shield, inter_font_family, mono_font_family, reset_blind_drag_click_guard,
    was_blind_drag_consumed,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, FontWeight, Hsla, MouseButton,
    SharedString, Window, div, px,
};

/// Selects a concise localized string literal matching `locale` when a micro-label does not
/// carry a dedicated catalog entry.
pub(super) const fn bi(locale: Locale, zh: &'static str, en: &'static str) -> &'static str {
    match locale {
        Locale::ZhCn => zh,
        Locale::EnUs => en,
    }
}

/// Renders two equal-width cards side by side inside a `ContentIsland`.
pub(super) fn two_col_row(
    left: AnyElement,
    right: AnyElement,
    gap: f32,
    ui_scale: f32,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_stretch()
        .gap(px(spx(ui_scale, gap)))
        .child(div().flex_1().min_w_0().flex().child(left))
        .child(div().flex_1().min_w_0().flex().child(right))
        .into_any_element()
}

/// Compact `r=6` section-header accessory pill button (`p=[3, 8]`, `9.0px`).
pub(super) fn sec_pill_btn(
    id: impl Into<ElementId>,
    label: &str,
    bg: Hsla,
    fg: Hsla,
    bold_weight: Option<FontWeight>,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .rounded(px(spx(ui_scale, 6.0)))
        .bg(bg)
        .hover(|s| s.opacity(0.86))
        .py(px(spx(ui_scale, 3.0)))
        .px(px(spx(ui_scale, 8.0)))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(px(spx(ui_scale, 9.0)))
        .line_height(px(spx(ui_scale, 12.0)))
        .font_weight(bold_weight.unwrap_or(FontWeight::MEDIUM))
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label.to_owned())
        .into_any_element()
}

/// Zero-border `r=7` action button used inside Bento subcards (`h=25..27`).
#[expect(
    clippy::too_many_arguments,
    reason = "button helper binds id, label, dimensions, colors, state, scale, and click callback"
)]
pub(super) fn card_action_btn(
    id: impl Into<SharedString>,
    label: &str,
    height_px: f32,
    pad_x: f32,
    font_px: f32,
    bg: Hsla,
    fg: Hsla,
    weight: FontWeight,
    disabled: bool,
    fill_width: bool,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let shared_id: SharedString = id.into();
    let debug_id = shared_id.clone();
    div()
        .id(shared_id)
        .debug_selector(move || debug_id.to_string())
        .when(!disabled, |el| {
            el.cursor_pointer()
                .hover(|s| s.opacity(0.88))
                .active(|s| s.opacity(0.72))
        })
        .when(disabled, |el| el.opacity(0.55))
        .when(fill_width, |el| el.flex_1().min_w_0())
        .when(!fill_width, |el| el.flex_shrink_0())
        .h(px(spx(ui_scale, height_px)))
        .px(px(spx(ui_scale, pad_x)))
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, font_px + 3.5)))
        .font_weight(weight)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label.to_owned())
        .into_any_element()
}

/// Removable `r=5` tonal chip (`p=[3, 7]`) for regex rules and blacklisted applications.
#[expect(
    clippy::too_many_arguments,
    reason = "chip helper binds identity, label, colors, font choice, size, scale, and removal callback"
)]
pub(super) fn colored_removable_chip(
    id: SharedString,
    label: String,
    bg: Hsla,
    fg: Hsla,
    mono: bool,
    font_px: f32,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .rounded(px(spx(ui_scale, 5.0)))
        .bg(bg)
        .hover(|s| s.opacity(0.84))
        .py(px(spx(ui_scale, 3.0)))
        .px(px(spx(ui_scale, 7.0)))
        .when(mono, |el| el.font_family(mono_font_family()))
        .when(!mono, |el| el.font_family(inter_font_family()))
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, font_px + 3.2)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}

/// Horizontal Bento preference card pairing a title (and optional subtitle) on the left with
/// a segmented control or action cluster on the right (`r=10`, `bg_subcard`).
#[expect(
    clippy::too_many_arguments,
    reason = "horizontal row card binds title, optional subtitle, right accessory, padding, scale, and palette"
)]
pub(super) fn bento_horizontal_card(
    title: &str,
    title_badge: Option<AnyElement>,
    subtitle: Option<&str>,
    right: AnyElement,
    pad_y: f32,
    pad_x_left: f32,
    pad_x_right: f32,
    ui_scale: f32,
    bold_weight: FontWeight,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .rounded(px(spx(ui_scale, LayoutSpec::SETTINGS_CARD_RADIUS)))
        .bg(palette.bg_subcard)
        .pt(px(spx(ui_scale, pad_y)))
        .pb(px(spx(ui_scale, pad_y)))
        .pl(px(spx(ui_scale, pad_x_left)))
        .pr(px(spx(ui_scale, pad_x_right)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 10.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(spx(ui_scale, 1.5)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(spx(ui_scale, 6.0)))
                        .child(
                            div()
                                .text_size(px(spx(ui_scale, 10.2)))
                                .line_height(px(spx(ui_scale, 13.5)))
                                .font_weight(bold_weight)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(title.to_owned()),
                        )
                        .when_some(title_badge, |el, badge| el.child(badge)),
                )
                .when_some(subtitle.filter(|s| !s.is_empty()), |el, sub| {
                    el.child(
                        div()
                            .text_size(px(spx(ui_scale, 8.8)))
                            .line_height(px(spx(ui_scale, 12.0)))
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(sub.to_owned()),
                    )
                }),
        )
        .child(div().flex_shrink_0().child(right))
        .into_any_element()
}

/// Recessed zero-border text input slot (`bg_surface`, `r=7`) embedded inside a white Bento card.
#[expect(
    clippy::too_many_arguments,
    reason = "input slot helper binds shield id, input entity, dimensions, font mode, trailing badge, scale, and palette"
)]
pub(super) fn recessed_input_slot(
    shield_id: impl Into<SharedString>,
    input: &Entity<InputState>,
    height_px: f32,
    font_px: f32,
    mono: bool,
    trailing: Option<AnyElement>,
    ui_scale: f32,
    palette: &ThemePalette,
) -> Div {
    div()
        .w_full()
        .h(px(spx(ui_scale, height_px)))
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(palette.bg_surface)
        .px(px(spx(ui_scale, 9.0)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 6.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .when(mono, |el| el.font_family(mono_font_family()))
                .child(input_shield(
                    shield_id.into(),
                    Input::new(input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .text_size(px(spx(ui_scale, font_px)))
                        .into_any_element(),
                )),
        )
        .when_some(trailing, |el, node| {
            el.child(div().flex_shrink_0().child(node))
        })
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

    #[test]
    fn bilingual_helper_selects_matching_locale_copy() {
        assert_eq!(bi(Locale::ZhCn, "中文", "EN"), "中文");
        assert_eq!(bi(Locale::EnUs, "中文", "EN"), "EN");
    }
}
