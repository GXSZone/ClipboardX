use std::rc::Rc;

use clipboardx_model::{LayoutSpec, VaultEntry};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, MouseButton, SharedString, div, px};
use rust_i18n::t;

use crate::icons::{is_blind_dragging, reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::theme::glass::with_alpha;
use crate::theme::{ThemePalette, mono_font_family, ui_weight_bold};

use super::{VaultRowActions, motion, vault_badge_colors, vault_glass, vault_title_monogram};

/// Renders a single vault credential row in the left list island.
///
/// Mirrors the Liquid Glass v2 history row geometry (`h=47`, `gap=3`, `r=12`, `28×28 r=8` badge)
/// with an elevated floating white/tinted card, `3×22` mercury accent bar, and soft autofill pill
/// when active.
pub fn render_vault_list_row(
    ix: usize,
    entry: &VaultEntry,
    is_active: bool,
    is_pointer_hovered: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    actions: VaultRowActions,
) -> AnyElement {
    let spx = |base: f32| ((base * ui_scale) * 2.0).round() / 2.0;
    let row_h = (LayoutSpec::LIST_ROW_HEIGHT * ui_scale).round();
    let row_gap = (LayoutSpec::LIST_ROW_GAP * ui_scale).round().max(2.0);
    let row_stride = row_h + row_gap;
    let row_radius = spx(LayoutSpec::LIST_ROW_RADIUS);
    let badge_size = spx(LayoutSpec::TYPE_BADGE_SIZE);
    let badge_radius = spx(LayoutSpec::TYPE_BADGE_RADIUS);

    let glass = vault_glass(palette);
    let row_bg = if is_active {
        glass.selected_row_bg
    } else if is_pointer_hovered {
        glass.row_hover_bg
    } else {
        gpui_kit::transparent_black()
    };

    let subtitle = if entry.auto_submit {
        format!("{} · {}", entry.username, t!("vault.auto_enter_short"))
    } else {
        entry.username.clone()
    };

    let monogram = vault_title_monogram(&entry.title);
    let (badge_bg, badge_fg) = vault_badge_colors(&entry.title, palette, &glass);
    let bar_motion = if is_active {
        Some(motion::sample_row_bar(entry.id))
    } else {
        None
    };

    let on_activate = Rc::clone(&actions.on_activate);
    let on_hover = Rc::clone(&actions.on_hover);
    let on_ctx = Rc::clone(&actions.on_context_menu);
    let _ = &actions.on_quick_delete;

    div()
        .id(SharedString::from(format!("vault-row-{}", entry.id.0)))
        .w_full()
        .h(px(row_stride))
        .pb(px(row_gap))
        .active(|s| s.opacity(0.92))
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
                .relative()
                .size_full()
                .rounded(px(row_radius))
                .bg(row_bg)
                .when(is_active, |el| {
                    el.border_1()
                        .border_color(glass.selected_row_border)
                        .shadow(glass.selected_row_shadow())
                })
                .pl(px(if is_active { spx(6.0) } else { spx(9.0) }))
                .pr(px(spx(9.0)))
                .py(px(spx(6.0)))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(spx(8.0)))
                .when(bar_motion.is_some_and(|m| m.is_animating), |el| {
                    el.child(motion::vsync_frame_driver())
                })
                // Active 3px mercury accent bar with vertical spring pulse (22 -> 28 -> 22)
                .when_some(bar_motion, |el, bar| {
                    el.child(
                        div()
                            .w(px(3.0))
                            .h(px(spx(bar.height_px)))
                            .rounded(px(999.0))
                            .bg(glass.selected_row_bar)
                            .flex_shrink_0(),
                    )
                })
                // 28×28 r=8 monogram badge
                .child(
                    div()
                        .size(px(badge_size))
                        .rounded(px(badge_radius))
                        .bg(badge_bg)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(mono_font_family())
                        .text_size(px(spx(10.0)))
                        .font_weight(FontWeight::BOLD)
                        .text_color(badge_fg)
                        .child(monogram),
                )
                // Title & subtitle stack
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(px(spx(11.5)))
                                .line_height(px(spx(15.5)))
                                .font_weight(if is_active {
                                    ui_weight_bold()
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if is_active {
                                    glass.text_strong
                                } else {
                                    glass.text_body
                                })
                                .truncate()
                                .child(entry.title.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(spx(9.5)))
                                .line_height(px(spx(13.0)))
                                .text_color(if is_active {
                                    with_alpha(glass.accent_text, 0.82)
                                } else {
                                    glass.text_muted
                                })
                                .truncate()
                                .child(subtitle),
                        ),
                )
                // Active soft-blue autofill capsule
                .when(is_active, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(spx(7.0)))
                            .py(px(spx(2.5)))
                            .rounded(px(999.0))
                            .bg(glass.accent_soft_bg)
                            .text_size(px(spx(9.5)))
                            .line_height(px(spx(13.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.accent_text)
                            .child(t!("footer.autofill").to_string()),
                    )
                })
                // Inactive shortcut keycap (^1..^9)
                .when(!is_active && ix < 9, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .font_family(mono_font_family())
                            .text_size(px(spx(9.5)))
                            .line_height(px(spx(12.0)))
                            .text_color(glass.text_muted)
                            .child(format!("^{}", ix + 1)),
                    )
                }),
        )
        .into_any_element()
}
