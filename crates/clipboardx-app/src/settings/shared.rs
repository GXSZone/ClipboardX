use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use clipboardx_model::LayoutSpec;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, BoxShadow, FontWeight, Hsla, MouseButton, SharedString, Window, div, point, px,
};

use crate::icons::{reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::shell::spring::{SpringConfig, SpringState};
use crate::theme::glass::with_alpha;
use crate::theme::{GlassTokens, LiquidPillSpring, lerp_hsla, mono_font_family, ui_weight_bold};

pub(super) type CloseCallback = Rc<dyn Fn(&mut Window, &mut App)>;
pub(super) type SegmentClickHandler = Rc<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut App)>;

/// Per-toggle live animation snapshot consumed by [`toggle_track`].
#[derive(Clone, Copy, Debug)]
pub(super) struct ToggleMotion {
    /// Normalized knob progress in `[0.0, 1.0]` (`0.0` = off, `1.0` = on).
    pub progress: f32,
    /// Instantaneous normalized spring velocity for subtle elastic knob stretch.
    pub velocity: f32,
}

impl ToggleMotion {
    pub const fn settled(enabled: bool) -> Self {
        Self {
            progress: if enabled { 1.0 } else { 0.0 },
            velocity: 0.0,
        }
    }
}

/// Zero-dependency spring bank animating toggled switches (`0.0 <-> 1.0`) at 120Hz.
/// Automatically drops settled entries so idle cost is `0` memory and `0` CPU.
#[derive(Default)]
pub(super) struct ToggleSpringBank {
    active: HashMap<&'static str, SpringState>,
    last_tick: Option<Instant>,
}

impl ToggleSpringBank {
    const fn spring_config() -> SpringConfig {
        SpringConfig {
            stiffness: 460.0,
            damping: 29.0,
            rest_position_eps: 0.002,
            rest_velocity_eps: 0.01,
        }
    }

    /// Triggers an elastic transition for toggle `id` toward `new_enabled`.
    /// When `smooth_animation` is `false` (Reduce Motion), snaps instantaneously (`0ms`).
    pub fn trigger(&mut self, id: &'static str, new_enabled: bool, smooth_animation: bool) {
        if !smooth_animation {
            self.active.remove(id);
            if self.active.is_empty() {
                self.last_tick = None;
            }
            return;
        }
        let target = if new_enabled { 1.0 } else { 0.0 };
        let initial = if new_enabled { 0.0 } else { 1.0 };
        let entry = self
            .active
            .entry(id)
            .or_insert_with(|| SpringState::new(initial, target, Self::spring_config()));
        entry.retarget(target);
        if self.last_tick.is_none() {
            self.last_tick = Some(Instant::now());
        }
    }

    /// Returns the live motion state for toggle `id`, falling back to a settled snapshot.
    pub fn motion_for(&self, id: &'static str, enabled: bool) -> ToggleMotion {
        match self.active.get(id) {
            Some(spring) => ToggleMotion {
                progress: spring.position.clamp(0.0, 1.0),
                velocity: spring.velocity,
            },
            None => ToggleMotion::settled(enabled),
        }
    }

    pub fn is_animating(&self) -> bool {
        !self.active.is_empty()
    }

    /// Advances all active toggle springs deterministically by `dt_secs`.
    pub fn step_dt(&mut self, dt_secs: f32) -> bool {
        if self.active.is_empty() {
            self.last_tick = None;
            return false;
        }
        self.active.retain(|_, spring| {
            spring.step(dt_secs);
            !spring.is_settled()
        });
        if self.active.is_empty() {
            self.last_tick = None;
            false
        } else {
            true
        }
    }

    /// Advances active toggle springs using wall-clock frame delta (`0` CPU at rest).
    pub fn tick_now(&mut self) -> bool {
        if self.active.is_empty() {
            self.last_tick = None;
            return false;
        }
        let now = Instant::now();
        let dt = self
            .last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(1.0 / 240.0, 0.05);
        self.last_tick = Some(now);
        self.step_dt(dt)
    }
}

#[inline]
pub(super) fn spx(ui_scale: f32, base: f32) -> f32 {
    ((base * ui_scale) * 2.0).round() / 2.0
}

/// Computes uniform slot widths that fit a full-width recessed track inside `content_inner_width`.
pub(super) fn uniform_track_slot_widths(
    content_inner_width: f32,
    count: usize,
    pad_x: f32,
    slot_gap: f32,
) -> Vec<f32> {
    if count == 0 {
        return Vec::new();
    }
    let gaps = slot_gap * count.saturating_sub(1) as f32;
    // Account for 1px track border on left & right (`2.0`) plus horizontal padding (`pad_x * 2.0`).
    let usable = (content_inner_width - 2.0 - pad_x * 2.0 - gaps).max(count as f32 * 44.0);
    let slot_w = (usable / count as f32).floor();
    vec![slot_w; count]
}

pub(super) fn section_header(
    label: &str,
    right: Option<AnyElement>,
    glass: &GlassTokens,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .font_weight(ui_weight_bold())
                .text_color(glass.text_muted)
                .child(label.to_owned()),
        )
        .when_some(right, |el, node| el.child(node))
        .into_any_element()
}

/// L3 inner glass card (`r=14`, `card_bg`, `0.75px` hairline border).
pub(super) fn soft_group(pad_y: f32, pad_x: f32, gap: f32, glass: &GlassTokens) -> gpui_kit::Div {
    div()
        .w_full()
        .rounded(px(LayoutSpec::SETTINGS_CARD_RADIUS))
        .bg(glass.card_bg)
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .px(px(pad_x))
        .py(px(pad_y))
        .flex()
        .flex_col()
        .gap(px(gap))
}

/// L3 inner glass card container with zero outer padding and automatic `1px` dividers between rows.
pub(super) fn divided_card(rows: Vec<AnyElement>, glass: &GlassTokens) -> AnyElement {
    let mut card = div()
        .w_full()
        .rounded(px(LayoutSpec::SETTINGS_CARD_RADIUS))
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
            card = card.child(card_divider(glass));
        }
    }
    card.into_any_element()
}

/// Hairline `1px` horizontal divider inside L3 settings glass cards.
pub(super) fn card_divider(glass: &GlassTokens) -> AnyElement {
    div()
        .w_full()
        .h(px(1.0))
        .bg(glass.divider)
        .into_any_element()
}

/// Configuration for [`radio_card`].
pub(super) struct RadioCardProps<'a> {
    pub id: SharedString,
    pub title: &'a str,
    pub subtitle: &'a str,
    pub active: bool,
    pub disabled: bool,
}

/// Unified Apple Liquid Glass option card (`min_h=52, r=13`) with selected accent stroke,
/// elevation shadow, top-right `6×6` accent indicator dot, and tactile hover/active feedback.
pub(super) fn radio_card(
    props: RadioCardProps<'_>,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let active = props.active;
    let disabled = props.disabled;
    div()
        .id(props.id)
        .when(!disabled, |el| el.cursor_pointer())
        .flex_1()
        .min_w_0()
        .min_h(px(52.0))
        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
        .bg(if active {
            glass.selected_row_bg
        } else {
            glass.card_bg_subtle
        })
        .border(if active { px(1.5) } else { px(0.75) })
        .border_color(if active {
            glass.selected_card_border
        } else {
            glass.hairline_border
        })
        .when(active, |el| el.shadow(glass.selected_option_card_shadow()))
        .when(!disabled && !active, |el| {
            el.hover(|s| s.bg(glass.card_bg))
                .active(|s| s.opacity(0.86))
        })
        .when(!disabled && active, |el| el.active(|s| s.opacity(0.92)))
        .when(disabled, |el| el.opacity(0.55))
        .px(px(12.0))
        .py(px(8.5))
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .line_height(px(15.5))
                        .font_weight(ui_weight_bold())
                        .text_color(if disabled {
                            glass.text_muted
                        } else if active {
                            glass.accent_text
                        } else {
                            glass.text_strong
                        })
                        .truncate()
                        .child(props.title.to_owned()),
                )
                .when(active, |el| {
                    el.child(
                        div()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(glass.accent_primary),
                    )
                }),
        )
        .child(
            div()
                .text_size(px(9.5))
                .line_height(px(13.0))
                .text_color(if active {
                    with_alpha(glass.accent_text, 0.78)
                } else {
                    glass.text_muted
                })
                .truncate()
                .child(props.subtitle.to_owned()),
        )
        .into_any_element()
}

/// Geometry descriptor for a physics-driven [`LiquidPillSpring`] segmented control.
pub(super) struct SlidingSegmentSpec<'a> {
    pub id_prefix: &'static str,
    pub slot_widths: &'a [f32],
    pub track_height: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub slot_gap: f32,
    pub font_px: f32,
    pub monospace: bool,
    pub active_index: Option<usize>,
}

/// Fixed-geometry recessed track driven by [`LiquidPillSpring`] with 120Hz elastic thumb
/// deformation and smooth label ink cross-fade.
pub(super) fn sliding_segment_bar(
    spec: SlidingSegmentSpec<'_>,
    items: Vec<(String, SegmentClickHandler)>,
    spring: &LiquidPillSpring,
    glass: &GlassTokens,
) -> AnyElement {
    let slot_count = items.len();
    let total_slots_w: f32 = spec.slot_widths.iter().copied().sum();
    let total_gaps = spec.slot_gap * slot_count.saturating_sub(1) as f32;
    let inner_w = total_slots_w + total_gaps + spec.pad_x * 2.0;
    let outer_w = inner_w + 2.0;
    let thumb_h = (spec.track_height - 2.0 - spec.pad_y * 2.0).max(14.0);

    div()
        .w(px(outer_w))
        .h(px(spec.track_height))
        .flex_shrink_0()
        .rounded_full()
        .bg(glass.recessed_track_bg)
        .border_1()
        .border_color(glass.recessed_track_border)
        .relative()
        .when(spec.active_index.is_some(), |el| {
            el.child(spring.render_thumb(thumb_h, spec.pad_y, glass))
        })
        .child(
            div()
                .size_full()
                .px(px(spec.pad_x))
                .py(px(spec.pad_y))
                .flex()
                .items_center()
                .gap(px(spec.slot_gap))
                .children(items.into_iter().enumerate().map(|(idx, (label, cb))| {
                    let w = spec.slot_widths.get(idx).copied().unwrap_or(40.0);
                    let slot = LiquidPillSpring::slot_from_widths(
                        spec.slot_widths,
                        idx,
                        spec.slot_gap,
                        spec.pad_x,
                    );
                    let active = spec.active_index == Some(idx);
                    let blend = if spec.active_index.is_some() {
                        spring.text_color_blend(slot)
                    } else {
                        0.0
                    };
                    let fg = lerp_hsla(glass.text_secondary, glass.accent_text, blend);
                    div()
                        .id(SharedString::from(format!("{}-{idx}", spec.id_prefix)))
                        .relative()
                        .cursor_pointer()
                        .w(px(w))
                        .h(px(thumb_h))
                        .rounded_full()
                        .when(!active, |el| el.hover(|s| s.text_color(glass.text_strong)))
                        .active(|s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(spec.monospace, |el| el.font_family(mono_font_family()))
                        .text_size(px(spec.font_px))
                        .line_height(px(spec.font_px + 3.5))
                        .font_weight(if active || blend > 0.5 {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(fg)
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            reset_blind_drag_click_guard();
                        })
                        .on_click(move |ev, win, cx| {
                            if !was_blind_drag_consumed() {
                                cb(ev, win, cx);
                            }
                        })
                        .child(div().truncate().px(px(4.0)).child(label))
                })),
        )
        .into_any_element()
}

/// Apple Liquid Glass `32×18` toggle track consuming [`GlassTokens::liquid_toggle_style`] with
/// smooth color cross-fade, elastic knob displacement, and subtle velocity squash-and-stretch.
pub(super) fn toggle_track(
    enabled: bool,
    motion: ToggleMotion,
    glass: &GlassTokens,
) -> gpui_kit::Div {
    let style = glass.liquid_toggle_style(enabled);
    let progress = motion.progress.clamp(0.0, 1.0);
    let track_bg = lerp_hsla(glass.toggle_off_bg, glass.toggle_on_bg, progress);
    let stretch = (motion.velocity.abs() * 0.24).min(2.8);
    let knob_w = style.knob_size_px + stretch;
    let knob_h = style.knob_size_px;
    let travel = (style.width_px - style.padding_px * 2.0 - knob_w).max(0.0);
    let knob_left = style.padding_px + progress * travel;

    let knob_shadow = vec![BoxShadow {
        color: with_alpha(gpui_kit::rgb(0x000000).into(), 0.16),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.5),
        spread_radius: px(0.0),
        inset: false,
    }];

    div()
        .w(px(style.width_px))
        .h(px(style.height_px))
        .flex_shrink_0()
        .rounded_full()
        .bg(track_bg)
        .relative()
        .child(
            div()
                .absolute()
                .left(px(knob_left))
                .top(px(style.padding_px))
                .w(px(knob_w))
                .h(px(knob_h))
                .rounded_full()
                .bg(style.knob_bg)
                .shadow(knob_shadow),
        )
}

pub(super) fn toggle_switch(
    id: &'static str,
    enabled: bool,
    motion: ToggleMotion,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    toggle_track(enabled, motion, glass)
        .id(id)
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.82))
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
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
    motion: ToggleMotion,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    clean_toggle_row_props(
        ToggleRowProps {
            id,
            label,
            sublabel,
            enabled,
            disabled: false,
            motion,
        },
        glass,
        on_click,
    )
}

/// Configuration for [`clean_toggle_row_props`].
pub(super) struct ToggleRowProps<'a> {
    pub id: &'static str,
    pub label: &'a str,
    pub sublabel: &'a str,
    pub enabled: bool,
    pub disabled: bool,
    pub motion: ToggleMotion,
}

pub(super) fn clean_toggle_row_props(
    props: ToggleRowProps<'_>,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let disabled = props.disabled;
    div()
        .w_full()
        .p(px(3.0))
        .child(
            div()
                .id(props.id)
                .rounded(px(10.0))
                .when(!disabled, |el| {
                    el.cursor_pointer()
                        .hover(|s| s.bg(glass.row_hover_bg))
                        .active(|s| s.opacity(0.90))
                })
                .when(disabled, |el| el.opacity(0.55))
                .w_full()
                .px(px(10.0))
                .py(px(5.5))
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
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
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_body)
                                .truncate()
                                .child(props.label.to_owned()),
                        )
                        .when(!props.sublabel.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(props.sublabel.to_owned()),
                            )
                        }),
                )
                .child(toggle_track(props.enabled, props.motion, glass)),
        )
        .into_any_element()
}

/// Compact pill keycap (`r=999`, `keycap_bg`, `0.75px` border).
pub(super) fn keycap_pill(label: String, active: bool, glass: &GlassTokens) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(9.0))
        .py(px(3.0))
        .rounded_full()
        .bg(if active {
            glass.accent_soft_bg
        } else {
            glass.keycap_bg
        })
        .border(px(0.75))
        .border_color(if active {
            glass.accent_soft_border
        } else {
            glass.keycap_border
        })
        .font_family(mono_font_family())
        .text_size(px(10.0))
        .line_height(px(14.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(if active {
            glass.accent_text
        } else {
            glass.text_body
        })
        .child(label)
        .into_any_element()
}

/// 3D liquid gradient primary CTA pill (`r=999`, `primary_cta_bg` + `primary_cta_compact_shadow`).
pub(super) fn primary_cta_pill(
    id: impl Into<SharedString>,
    label: String,
    height: f32,
    busy: bool,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut el = div()
        .id(id.into())
        .when(!busy, |d| {
            d.cursor_pointer()
                .hover(|s| s.opacity(0.93))
                .active(|s| s.opacity(0.84))
        })
        .h(px(height))
        .px(px(13.0))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.5))
        .line_height(px(14.0))
        .font_weight(ui_weight_bold())
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !busy && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(div().truncate().child(label));

    if busy {
        el = el
            .bg(glass.accent_soft_bg)
            .border(px(0.75))
            .border_color(glass.accent_soft_border)
            .text_color(glass.accent_text);
    } else {
        el = el
            .bg(glass.primary_cta_bg())
            .border(px(0.75))
            .border_color(glass.cta_border)
            .shadow(glass.primary_cta_compact_shadow())
            .text_color(glass.accent_on_primary);
    }

    el.into_any_element()
}

/// Secondary pill button (`r=999`): soft gray (`soft_blue = false`) or soft accent blue (`soft_blue = true`).
pub(super) fn secondary_pill(
    id: impl Into<SharedString>,
    label: String,
    height: f32,
    soft_blue: bool,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let bg = if soft_blue {
        glass.accent_soft_bg
    } else {
        glass.close_btn_bg
    };
    let hover_bg = if soft_blue {
        with_alpha(
            glass.accent_primary,
            if glass.is_dark { 0.28 } else { 0.18 },
        )
    } else {
        glass.close_btn_hover_bg
    };
    let fg = if soft_blue {
        glass.accent_text
    } else {
        glass.text_body
    };

    div()
        .id(id.into())
        .cursor_pointer()
        .h(px(height))
        .px(px(10.0))
        .rounded_full()
        .bg(bg)
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.82))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.5))
        .line_height(px(14.0))
        .font_weight(ui_weight_bold())
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(div().truncate().child(label))
        .into_any_element()
}

/// Green status pill bar (`r=999`, `7×7` green dot, bold green ink, optional trailing badge).
pub(super) fn status_green_capsule(
    text: String,
    trailing_badge: Option<String>,
    glass: &GlassTokens,
) -> AnyElement {
    div()
        .w_full()
        .min_h(px(34.0))
        .rounded_full()
        .bg(glass.status_green_bg)
        .border(px(0.75))
        .border_color(glass.status_green_border)
        .pl(px(13.0))
        .pr(px(10.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .size(px(7.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(glass.status_green_dot),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.status_green_text)
                        .truncate()
                        .child(text),
                ),
        )
        .when_some(trailing_badge, |el, badge| {
            el.child(
                div()
                    .flex_shrink_0()
                    .px(px(9.0))
                    .py(px(2.5))
                    .rounded_full()
                    .bg(glass.status_green_dot)
                    .text_size(px(9.5))
                    .line_height(px(13.0))
                    .font_weight(ui_weight_bold())
                    .text_color(gpui_kit::rgb(0xFFFFFF))
                    .child(badge),
            )
        })
        .into_any_element()
}

/// Neutral pill input container (`r=999`, `keycap_bg`, `0.75px` border).
pub(super) fn pill_input_well(height: f32, glass: &GlassTokens) -> gpui_kit::Div {
    div()
        .h(px(height))
        .rounded_full()
        .bg(glass.keycap_bg)
        .border(px(0.75))
        .border_color(glass.keycap_border)
        .px(px(10.0))
        .flex()
        .items_center()
}

/// Colored semantic dot helper for status banners or sidebar badges.
pub(super) fn semantic_badge_colors(
    base_rgb: u32,
    active: bool,
    glass: &GlassTokens,
) -> (Hsla, Hsla) {
    let base: Hsla = gpui_kit::rgb(base_rgb).into();
    if active {
        (base, gpui_kit::rgb(0xFFFFFF).into())
    } else {
        let bg = with_alpha(base, if glass.is_dark { 0.24 } else { 0.14 });
        let fg = if glass.is_dark {
            lerp_hsla(base, gpui_kit::rgb(0xFFFFFF).into(), 0.28)
        } else {
            base
        };
        (bg, fg)
    }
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

    #[test]
    fn toggle_spring_bank_converges_clears_at_rest_and_respects_reduce_motion() {
        let mut bank = ToggleSpringBank::default();
        assert!(!bank.is_animating());

        // Reduce motion snaps immediately with zero active springs.
        bank.trigger("toggle-demo", true, false);
        assert!(!bank.is_animating());
        assert_eq!(bank.motion_for("toggle-demo", true).progress, 1.0);

        // Smooth animation slides smoothly from 0 -> 1 and evicts once settled (0 idle CPU).
        bank.trigger("toggle-demo", true, true);
        assert!(bank.is_animating());
        let mut steps = 0usize;
        let mut saw_mid = false;
        while bank.step_dt(1.0 / 120.0) && steps < 200 {
            let m = bank.motion_for("toggle-demo", true);
            if m.progress > 0.2 && m.progress < 0.8 {
                saw_mid = true;
            }
            steps += 1;
        }
        assert!(saw_mid, "expected smooth intermediate toggle motion");
        assert!(
            !bank.is_animating(),
            "settled toggle spring must be evicted for 0 idle CPU"
        );
        assert_eq!(bank.motion_for("toggle-demo", true).progress, 1.0);
    }

    #[test]
    fn uniform_track_slot_widths_fills_content_width_safely() {
        let widths = uniform_track_slot_widths(470.0, 3, 2.5, 2.0);
        assert_eq!(widths.len(), 3);
        let total = widths.iter().sum::<f32>() + 4.0 + 5.0 + 2.0;
        assert!((467.0..=470.0).contains(&total));
    }
}
