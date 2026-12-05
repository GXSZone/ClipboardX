//! Reusable Apple Liquid Glass UI primitives that require an explicit [`UiScale`] parameter so
//! every card, header, toggle, segmented control, and button scales strictly in lockstep.

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, BoxShadow, ClickEvent, Div, ElementId, FontWeight, SharedString, Window, div,
    point, px,
};

use crate::icons::{AppIcon, render_icon};
use crate::scale::UiScale;
use crate::spring::ToggleMotion;
use crate::theme::{GlassTokens, lerp_hsla, ui_weight_bold, vertical_gradient, with_alpha};

/// Click callback alias shared by reusable button and segmented-control primitives.
pub type ClickCallback = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Renders a scaled section header with optional trailing element.
pub fn section_header(
    label: impl Into<SharedString>,
    right: Option<AnyElement>,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(scale.px(8.0))
        .child(
            div()
                .text_size(scale.font(11.0))
                .line_height(scale.px(15.0))
                .font_weight(ui_weight_bold(prefer_semibold))
                .text_color(glass.text_muted)
                .child(label.into()),
        )
        .when_some(right, |el, node| el.child(node))
        .into_any_element()
}

/// Inner glass card container with scaled radius, padding, and gap.
pub fn glass_card(pad_y: f32, pad_x: f32, gap: f32, glass: &GlassTokens, scale: UiScale) -> Div {
    div()
        .w_full()
        .rounded(scale.radius(14.0))
        .bg(glass.card_bg)
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .px(scale.px(pad_x))
        .py(scale.px(pad_y))
        .flex()
        .flex_col()
        .gap(scale.px(gap))
}

/// Inner glass card container that automatically inserts scaled 1px dividers between rows.
pub fn divided_card(rows: Vec<AnyElement>, glass: &GlassTokens, scale: UiScale) -> AnyElement {
    let mut card = div()
        .w_full()
        .rounded(scale.radius(14.0))
        .bg(glass.card_bg)
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .overflow_hidden()
        .flex()
        .flex_col();
    let total = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        card = card.child(row);
        if idx + 1 < total {
            card = card.child(
                div()
                    .w_full()
                    .h(px(1.0))
                    .mx(scale.px(12.0))
                    .bg(glass.divider),
            );
        }
    }
    card.into_any_element()
}

/// Standard settings row with title, optional subtitle, and right-aligned control, fully scaled.
pub fn setting_row(
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    control: AnyElement,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
) -> AnyElement {
    div()
        .w_full()
        .px(scale.px(14.0))
        .py(scale.px(11.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(scale.px(12.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(scale.px(2.5))
                .child(
                    div()
                        .text_size(scale.font(12.5))
                        .line_height(scale.px(17.0))
                        .font_weight(ui_weight_bold(prefer_semibold))
                        .text_color(glass.text_strong)
                        .child(title.into()),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(scale.font(11.0))
                            .line_height(scale.px(15.0))
                            .text_color(glass.text_muted)
                            .child(sub),
                    )
                }),
        )
        .child(div().flex_shrink_0().child(control))
        .into_any_element()
}

/// Scaled Apple Liquid Glass toggle switch with smooth spring progress interpolation.
pub fn toggle_switch(
    id: impl Into<ElementId>,
    motion: ToggleMotion,
    glass: &GlassTokens,
    scale: UiScale,
    on_click: ClickCallback,
) -> AnyElement {
    let w = scale.dim(34.0);
    let h = scale.dim(20.0);
    let pad = scale.dim(2.0);
    let knob = (h - pad * 2.0).max(10.0);
    let travel = (w - pad * 2.0 - knob).max(0.0);
    let p = motion.progress.clamp(0.0, 1.0);
    let track_bg = lerp_hsla(glass.toggle_off_bg, glass.toggle_on_bg, p);
    let knob_x = pad + travel * p;

    div()
        .id(id)
        .w(px(w))
        .h(px(h))
        .rounded(px(h / 2.0))
        .bg(track_bg)
        .relative()
        .cursor_pointer()
        .on_click(move |ev, win, cx| on_click(ev, win, cx))
        .child(
            div()
                .absolute()
                .left(px(knob_x))
                .top(px(pad))
                .w(px(knob))
                .h(px(knob))
                .rounded(px(knob / 2.0))
                .bg(glass.toggle_knob_bg)
                .shadow(vec![BoxShadow {
                    color: with_alpha(gpui_kit::black(), 0.18),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.5),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        )
        .into_any_element()
}

/// Scaled 3D vertical-gradient primary action button.
pub fn primary_cta_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<AppIcon>,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    on_click: ClickCallback,
) -> AnyElement {
    let fg = glass.accent_on_primary;
    div()
        .id(id)
        .h(scale.px(28.0))
        .px(scale.px(12.0))
        .rounded(scale.radius(8.0))
        .bg(vertical_gradient(glass.cta_grad_top, glass.cta_grad_bottom))
        .border(px(0.75))
        .border_color(glass.cta_border)
        .flex()
        .items_center()
        .justify_center()
        .gap(scale.px(5.0))
        .cursor_pointer()
        .on_click(move |ev, win, cx| on_click(ev, win, cx))
        .when_some(icon, |el, ic| el.child(render_icon(ic, scale.px(13.0), fg)))
        .child(
            div()
                .text_size(scale.font(11.5))
                .line_height(scale.px(15.0))
                .font_weight(ui_weight_bold(prefer_semibold))
                .text_color(fg)
                .child(label.into()),
        )
        .into_any_element()
}

/// Scaled soft glass pill button for secondary actions.
pub fn secondary_pill_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<AppIcon>,
    active: bool,
    glass: &GlassTokens,
    scale: UiScale,
    on_click: ClickCallback,
) -> AnyElement {
    let bg = if active {
        glass.accent_soft_bg
    } else {
        glass.card_bg_subtle
    };
    let border = if active {
        glass.accent_soft_border
    } else {
        glass.hairline_border_strong
    };
    let fg = if active {
        glass.accent_text
    } else {
        glass.text_body
    };
    let hover_bg = glass.row_hover_bg;

    div()
        .id(id)
        .h(scale.px(28.0))
        .px(scale.px(11.0))
        .rounded(scale.radius(8.0))
        .bg(bg)
        .hover(move |s| s.bg(hover_bg))
        .border(px(0.75))
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(scale.px(5.0))
        .cursor_pointer()
        .on_click(move |ev, win, cx| on_click(ev, win, cx))
        .when_some(icon, |el, ic| el.child(render_icon(ic, scale.px(13.0), fg)))
        .child(
            div()
                .text_size(scale.font(11.5))
                .line_height(scale.px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.into()),
        )
        .into_any_element()
}

/// Scaled destructive action button (such as one-click history purge with confirmation).
pub fn danger_action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: Option<AppIcon>,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    on_click: ClickCallback,
) -> AnyElement {
    let fg = glass.danger_text;
    let hover_bg = glass.danger_hover_bg;

    div()
        .id(id)
        .h(scale.px(28.0))
        .px(scale.px(12.0))
        .rounded(scale.radius(8.0))
        .bg(with_alpha(fg, 0.08))
        .hover(move |s| s.bg(hover_bg))
        .border(px(0.75))
        .border_color(with_alpha(fg, 0.28))
        .flex()
        .items_center()
        .justify_center()
        .gap(scale.px(5.0))
        .cursor_pointer()
        .on_click(move |ev, win, cx| on_click(ev, win, cx))
        .when_some(icon, |el, ic| el.child(render_icon(ic, scale.px(13.0), fg)))
        .child(
            div()
                .text_size(scale.font(11.5))
                .line_height(scale.px(15.0))
                .font_weight(ui_weight_bold(prefer_semibold))
                .text_color(fg)
                .child(label.into()),
        )
        .into_any_element()
}

/// Scaled circular glass close button (`26×26` at 100%).
pub fn close_circle_button(
    id: impl Into<ElementId>,
    glass: &GlassTokens,
    scale: UiScale,
    on_click: ClickCallback,
) -> AnyElement {
    let sz = scale.dim(26.0);
    let hover_bg = glass.close_btn_hover_bg;
    div()
        .id(id)
        .w(px(sz))
        .h(px(sz))
        .rounded(px(sz / 2.0))
        .bg(glass.close_btn_bg)
        .hover(move |s| s.bg(hover_bg))
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .on_click(move |ev, win, cx| on_click(ev, win, cx))
        .child(render_icon(
            AppIcon::Close,
            scale.px(12.0),
            glass.text_secondary,
        ))
        .into_any_element()
}

/// Scaled keyboard keycap badge (e.g. `Alt+V`, `Enter`).
pub fn keycap_badge(
    text: impl Into<SharedString>,
    glass: &GlassTokens,
    scale: UiScale,
) -> AnyElement {
    div()
        .px(scale.px(7.0))
        .py(scale.px(2.5))
        .rounded(scale.radius(6.0))
        .bg(glass.keycap_bg)
        .border(px(0.75))
        .border_color(glass.keycap_border)
        .text_size(scale.font(10.5))
        .line_height(scale.px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(glass.text_secondary)
        .child(text.into())
        .into_any_element()
}

/// Scaled recessed segmented selector bar where every segment scales uniformly.
pub fn segmented_control(
    id_prefix: &'static str,
    options: Vec<(SharedString, bool, ClickCallback)>,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
) -> AnyElement {
    let mut track = div()
        .w_full()
        .p(scale.px(3.0))
        .rounded(scale.radius(10.0))
        .bg(glass.recessed_track_bg)
        .border(px(0.75))
        .border_color(glass.recessed_track_border)
        .flex()
        .items_center()
        .gap(scale.px(3.0));

    for (idx, (label, selected, on_click)) in options.into_iter().enumerate() {
        let mut btn = div()
            .id((id_prefix, idx))
            .flex_1()
            .h(scale.px(28.0))
            .px(scale.px(8.0))
            .rounded(scale.radius(7.5))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_click(move |ev, win, cx| on_click(ev, win, cx));

        if selected {
            btn = btn
                .bg(glass.pill_thumb_bg)
                .border(px(0.75))
                .border_color(glass.pill_thumb_border)
                .child(
                    div()
                        .text_size(scale.font(11.5))
                        .line_height(scale.px(15.0))
                        .font_weight(ui_weight_bold(prefer_semibold))
                        .text_color(glass.accent_text)
                        .child(label),
                );
        } else {
            let hover_bg = glass.row_hover_bg;
            btn = btn.hover(move |s| s.bg(hover_bg)).child(
                div()
                    .text_size(scale.font(11.5))
                    .line_height(scale.px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(glass.text_secondary)
                    .child(label),
            );
        }
        track = track.child(btn);
    }

    track.into_any_element()
}

/// Scaled green health/encryption status capsule.
pub fn status_capsule(
    text: impl Into<SharedString>,
    glass: &GlassTokens,
    scale: UiScale,
) -> AnyElement {
    let dot_sz = scale.dim(6.5);
    div()
        .w_full()
        .px(scale.px(11.0))
        .py(scale.px(7.0))
        .rounded(scale.radius(9.0))
        .bg(glass.status_green_bg)
        .border(px(0.75))
        .border_color(glass.status_green_border)
        .flex()
        .items_center()
        .gap(scale.px(7.0))
        .child(
            div()
                .w(px(dot_sz))
                .h(px(dot_sz))
                .rounded(px(dot_sz / 2.0))
                .bg(glass.status_green_dot)
                .flex_shrink_0(),
        )
        .child(
            div()
                .text_size(scale.font(11.0))
                .line_height(scale.px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(glass.status_green_text)
                .child(text.into()),
        )
        .into_any_element()
}
