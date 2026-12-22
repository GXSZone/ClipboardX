//! Small pure GPUI element builders shared by the clipboard/vault list rows.
//!
//! Moved verbatim from `history/list_view.rs`; behavior is unchanged.

use std::ops::Range;

use cbx_ui_primitives::{
    KitIcon, ThemePalette, inter_font_family, is_blind_dragging, kit_icon,
    reset_blind_drag_click_guard, spx, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, FontWeight, HighlightStyle, Hsla, MouseButton, SharedString, StyledText, div,
    px,
};

pub(super) fn highlighted_styled_text(
    text: String,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
) -> AnyElement {
    if highlights.is_empty() {
        StyledText::new(text).into_any_element()
    } else {
        StyledText::new(text)
            .with_highlights(highlights)
            .into_any_element()
    }
}

pub(super) fn derived_badge_pill(
    compact: bool,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .rounded(px(spx(ui_scale, 4.0)))
        .bg(palette.accent_amber_soft)
        .px(px(spx(ui_scale, 4.5)))
        .py(px(spx(ui_scale, if compact { 1.5 } else { 0.5 })))
        .font_family(inter_font_family())
        .text_size(px(spx(ui_scale, 8.2)))
        .line_height(px(spx(ui_scale, 11.0)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.accent_amber_ink)
        .child(cbx_runtime::t!("editor.derived_badge").to_string())
        .into_any_element()
}

/// Renders a zero-border rounded checkbox tile for dual-pane batch management mode.
pub(super) fn render_batch_checkbox(
    checked: bool,
    hovered: bool,
    box_px: f32,
    radius_px: f32,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let sz = spx(ui_scale, box_px);
    let r = spx(ui_scale, radius_px);
    if checked {
        div()
            .size(px(sz))
            .rounded(px(r))
            .bg(palette.accent_blue)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(kit_icon(
                KitIcon::Check,
                spx(ui_scale, box_px - 4.5),
                palette.accent_on_primary,
            ))
            .into_any_element()
    } else {
        div()
            .size(px(sz))
            .rounded(px(r))
            .bg(if hovered {
                palette.accent_blue_soft
            } else {
                palette.bg_control_secondary
            })
            .flex_shrink_0()
            .into_any_element()
    }
}

pub(super) struct RowMicroBtnStyle {
    pub(super) size: f32,
    pub(super) radius: f32,
    pub(super) bg: Hsla,
    pub(super) hover_bg: Hsla,
    pub(super) elevated: bool,
}

pub(super) fn row_micro_action_btn(
    id: String,
    style: RowMicroBtnStyle,
    palette: &ThemePalette,
    icon: AnyElement,
    on_trigger: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let shadows = palette.segmented_pill_shadows();
    let hover_bg = style.hover_bg;
    div()
        .id(SharedString::from(id))
        .cursor_pointer()
        .size(px(style.size))
        .rounded(px(style.radius))
        .bg(style.bg)
        .when(style.elevated, |el| el.shadow(shadows))
        .hover(move |s| s.bg(hover_bg))
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_trigger(cx);
            }
        })
        .child(icon)
        .into_any_element()
}
