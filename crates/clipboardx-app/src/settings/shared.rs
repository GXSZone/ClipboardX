use std::rc::Rc;

use clipboardx_model::LayoutSpec;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, SharedString, Window, div, px};

use crate::icons::was_blind_drag_consumed;
use crate::theme::ThemePalette;

pub(super) type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
pub(super) type SegmentClickHandler = Rc<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut App)>;

#[inline]
pub(super) fn spx(ui_scale: f32, base: f32) -> f32 {
    ((base * ui_scale) * 2.0).round() / 2.0
}

pub(super) fn section_header(
    label: &str,
    right: Option<AnyElement>,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child(label.to_owned()),
        )
        .when_some(right, |el, node| el.child(node))
        .into_any_element()
}

pub(super) fn soft_group(
    pad_y: f32,
    pad_x: f32,
    gap: f32,
    palette: &ThemePalette,
) -> gpui_kit::Div {
    div()
        .w_full()
        .rounded(px(LayoutSpec::SETTINGS_CARD_RADIUS))
        .bg(palette.bg_code)
        .px(px(pad_x))
        .py(px(pad_y))
        .flex()
        .flex_col()
        .gap(px(gap))
}

pub(super) fn lang_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .h(px(22.0))
        .rounded(px(6.0))
        .bg(if active {
            palette.bg_selected
        } else {
            gpui_kit::transparent_black()
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.5))
        .line_height(px(14.0))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            palette.accent_blue
        } else {
            palette.text_muted
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}

pub(super) fn clean_segment_bar(
    track_bg: gpui_kit::Hsla,
    items: Vec<(String, bool, SegmentClickHandler)>,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .rounded(px(8.0))
        .bg(track_bg)
        .p(px(3.0))
        .flex()
        .items_center()
        .gap(px(3.0))
        .children(
            items
                .into_iter()
                .enumerate()
                .map(|(idx, (label, active, cb))| {
                    div()
                        .id(SharedString::from(format!("clean-seg-{idx}-{label}")))
                        .cursor_pointer()
                        .flex_1()
                        .py(px(5.0))
                        .px(px(8.0))
                        .rounded(px(6.0))
                        .bg(if active {
                            palette.bg_selected
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                        .flex()
                        .items_center()
                        .justify_center()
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
                        .on_click(move |ev, win, cx| {
                            if !was_blind_drag_consumed() {
                                cb(ev, win, cx);
                            }
                        })
                        .child(label)
                }),
        )
        .into_any_element()
}

fn toggle_track(enabled: bool, palette: &ThemePalette) -> gpui_kit::Div {
    div()
        .w(px(32.0))
        .h(px(18.0))
        .flex_shrink_0()
        .rounded(px(999.0))
        .bg(if enabled {
            palette.accent_blue
        } else {
            palette.bg_elevated
        })
        .p(px(2.0))
        .flex()
        .items_center()
        .justify_end()
        .when(!enabled, |el| el.justify_start())
        .child(
            div()
                .size(px(14.0))
                .rounded(px(999.0))
                .bg(gpui_kit::rgb(0xFFFFFF)),
        )
}

pub(super) fn toggle_switch(
    id: &'static str,
    enabled: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    toggle_track(enabled, palette)
        .id(id)
        .cursor_pointer()
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .into_any_element()
}

pub(super) fn clean_toggle_row(
    id: &'static str,
    label: &str,
    sublabel: &str,
    enabled: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    clean_toggle_row_stateful(id, label, sublabel, enabled, false, palette, on_click)
}

pub(super) fn clean_toggle_row_stateful(
    id: &'static str,
    label: &str,
    sublabel: &str,
    enabled: bool,
    disabled: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .when(!disabled, |el| el.cursor_pointer())
        .when(disabled, |el| el.opacity(0.55))
        .w_full()
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .truncate()
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(14.0))
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(sublabel.to_owned()),
                ),
        )
        .child(toggle_track(enabled, palette))
        .into_any_element()
}

pub(super) fn next_cycle<T: Copy + PartialEq>(options: &[T], current: T) -> T {
    if options.is_empty() {
        return current;
    }
    let idx = options
        .iter()
        .position(|&v| v == current)
        .map(|i| (i + 1) % options.len())
        .unwrap_or(0);
    options.get(idx).copied().unwrap_or(current)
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
