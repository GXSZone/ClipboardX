use std::rc::Rc;

use clipboardx_model::LayoutSpec;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Entity, FontWeight, SharedString, div, px, relative};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon, input_shield};
use crate::theme::{GlassTokens, ThemePalette, ui_weight_bold};

use super::{
    VaultCallbacks, VaultUiState, evaluate_password_strength, liquid_toggle_animated, motion,
    primary_cta_hover_bg, vault_glass,
};

/// Formats the localized strength badge text for the 4-segment meter.
pub(crate) fn localized_password_strength_summary(segments: u8, len: usize) -> Option<String> {
    if len == 0 {
        return None;
    }
    let summary = match segments {
        4 => t!("vault.password_strength_strong", len = len).to_string(),
        3 => t!("vault.password_strength_good", len = len).to_string(),
        2 => t!("vault.password_strength_medium", len = len).to_string(),
        _ => t!("vault.password_strength_weak", len = len).to_string(),
    };
    Some(summary)
}

/// Renders the Liquid Glass v2 inline credential creation / edit form inside the right island.
///
/// Uses an `overflow_y_scroll()` body container so stacked `r=12 h=35` glass field slots and the
/// 4-segment strength meter never clip at compact window heights while keeping the save footer pinned.
pub(crate) fn render_editor_card(
    state: &VaultUiState,
    password_value: &str,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    let glass = vault_glass(palette);
    let heading = if state.editing_id.is_some() {
        t!("vault.edit_title").to_string()
    } else {
        t!("vault.new_title").to_string()
    };

    let (strength_segs, _legacy_label) = evaluate_password_strength(password_value);
    let pw_len = password_value.chars().count();
    let strength_bar_color = match strength_segs {
        4 | 3 => palette.accent_green,
        2 => palette.accent_amber,
        1 => palette.accent_red,
        _ => glass.recessed_track_bg,
    };
    let strength_text_color = match strength_segs {
        4 | 3 => glass.status_green_text,
        2 => palette.accent_amber,
        1 => glass.danger_text,
        _ => glass.text_muted,
    };
    let strength_summary = localized_password_strength_summary(strength_segs, pw_len);
    let editor_motion = motion::sample_editor_motion(strength_segs, state.editor_auto_submit);
    let cta_hover = primary_cta_hover_bg(&glass);

    let on_save = Rc::clone(&callbacks.on_save_editor);
    let on_cancel = Rc::clone(&callbacks.on_cancel_editor);
    let on_cancel_top = Rc::clone(&callbacks.on_cancel_editor);
    let on_toggle = Rc::clone(&callbacks.on_toggle_editor_submit);
    let on_gen = Rc::clone(&callbacks.on_generate_password);
    let on_mask = Rc::clone(&callbacks.on_toggle_editor_pass_mask);

    div()
        .relative()
        .size_full()
        .rounded(px(LayoutSpec::RIGHT_SURFACE_RADIUS))
        .bg(glass.island_right_bg)
        .border_1()
        .border_color(glass.island_right_border)
        .shadow(glass.island_card_shadow())
        .overflow_hidden()
        .pt(px(14.0))
        .px(px(16.0))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(9.0))
        .when(editor_motion.is_animating, |el| {
            el.child(motion::vsync_frame_driver())
        })
        // Header row: 14.5px Bold heading + validation error or clickable Esc Cancel
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(14.5))
                        .line_height(px(20.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.text_strong)
                        .child(heading),
                )
                .child(if let Some(err) = &state.editor_error {
                    div()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.danger_text)
                        .truncate()
                        .child(err.clone())
                        .into_any_element()
                } else {
                    div()
                        .id("vault-editor-esc-top")
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_muted)
                        .hover(|s| s.text_color(glass.text_strong))
                        .on_click(move |_, _, cx| on_cancel_top(cx))
                        .child(t!("vault.esc_cancel").to_string())
                        .into_any_element()
                }),
        )
        // Scrollable form body (guarantees zero clipping on compact window heights)
        .child(
            div()
                .id("vault-editor-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(9.0))
                .child(editor_field_slot(
                    "title",
                    t!("vault.title_label").to_string(),
                    &state.title_input,
                    None,
                    &glass,
                ))
                .child(editor_field_slot(
                    "username",
                    t!("vault.username_email_label").to_string(),
                    &state.user_input,
                    None,
                    &glass,
                ))
                .child(editor_field_slot(
                    "password",
                    t!("vault.encrypted_password_label").to_string(),
                    &state.pass_input,
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("vault-gen-strong-pw")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(999.0))
                                    .bg(glass.accent_soft_bg)
                                    .hover(|s| s.bg(glass.accent_soft_border))
                                    .active(|s| s.opacity(0.76))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .on_click(move |_, win, cx| on_gen(win, cx))
                                    .child(app_icon(AppIcon::Sparkles, 10.0, glass.accent_text))
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .line_height(px(13.5))
                                            .font_weight(ui_weight_bold())
                                            .text_color(glass.accent_text)
                                            .child(t!("vault.generate_pw_short").to_string()),
                                    ),
                            )
                            .child(
                                div()
                                    .id("vault-editor-toggle-mask")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(999.0))
                                    .bg(if state.reveal_editor_password {
                                        glass.accent_soft_bg
                                    } else {
                                        glass.close_btn_bg
                                    })
                                    .hover(|s| {
                                        s.bg(if state.reveal_editor_password {
                                            glass.accent_soft_border
                                        } else {
                                            glass.close_btn_hover_bg
                                        })
                                    })
                                    .active(|s| s.opacity(0.76))
                                    .text_size(px(10.0))
                                    .line_height(px(13.5))
                                    .font_weight(ui_weight_bold())
                                    .text_color(if state.reveal_editor_password {
                                        glass.accent_text
                                    } else {
                                        glass.text_body
                                    })
                                    .on_click(move |_, win, cx| on_mask(win, cx))
                                    .child(if state.reveal_editor_password {
                                        t!("vault.hide").to_string()
                                    } else {
                                        t!("vault.show").to_string()
                                    }),
                            )
                            .into_any_element(),
                    ),
                    &glass,
                ))
                // 4-segment green password strength bar (h=5, r=999, gap=5) with staggered fill-in
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(div().w_full().flex().items_center().gap(px(5.0)).children(
                            (0..4usize).map(|idx| {
                                let fill = editor_motion.segment_fills[idx];
                                div()
                                    .flex_1()
                                    .h(px(5.0))
                                    .rounded(px(999.0))
                                    .bg(glass.recessed_track_bg)
                                    .overflow_hidden()
                                    .when(fill > 0.01, |el| {
                                        el.child(
                                            div()
                                                .h_full()
                                                .w(relative(fill))
                                                .rounded(px(999.0))
                                                .bg(strength_bar_color)
                                                .opacity(0.35 + 0.65 * fill),
                                        )
                                    })
                            }),
                        ))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .line_height(px(14.0))
                                        .text_color(glass.text_muted)
                                        .truncate()
                                        .child(t!("vault.password_strength_hint").to_string()),
                                )
                                .when_some(strength_summary, |el, summary| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(10.0))
                                            .line_height(px(14.0))
                                            .font_weight(ui_weight_bold())
                                            .text_color(strength_text_color)
                                            .child(summary),
                                    )
                                }),
                        ),
                )
                .child(editor_field_slot(
                    "note",
                    t!("vault.note_optional").to_string(),
                    &state.note_input,
                    None,
                    &glass,
                )),
        )
        // Pinned footer: 32×18 auto-submit toggle + Cancel gray capsule + 3D blue Save CTA
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .pt(px(4.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .id("vault-editor-auto-submit")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .on_click(move |_, _, cx| on_toggle(cx))
                        .child(liquid_toggle_animated(
                            editor_motion.toggle_progress,
                            &glass,
                        ))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(15.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_body)
                                .child(t!("vault.auto_enter_after_fill").to_string()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id("vault-editor-cancel")
                                .cursor_pointer()
                                .h(px(31.0))
                                .px(px(12.0))
                                .rounded(px(999.0))
                                .bg(glass.close_btn_bg)
                                .hover(|s| s.bg(glass.close_btn_hover_bg))
                                .active(|s| s.opacity(0.78))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.0))
                                .line_height(px(15.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_body)
                                .on_click(move |_, _, cx| on_cancel(cx))
                                .child(t!("vault.cancel_btn").to_string()),
                        )
                        .child(
                            div()
                                .id("vault-editor-save")
                                .cursor_pointer()
                                .h(px(31.0))
                                .pl(px(15.0))
                                .pr(px(14.0))
                                .rounded(px(999.0))
                                .bg(glass.primary_cta_bg())
                                .hover(move |s| s.bg(cta_hover))
                                .active(|s| s.opacity(0.88))
                                .border_1()
                                .border_color(glass.cta_border)
                                .shadow(glass.primary_cta_shadow())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.accent_on_primary)
                                .on_click(move |_, window, cx| on_save(window, cx))
                                .child(t!("vault.save_to_vault").to_string()),
                        ),
                ),
        )
        .into_any_element()
}

fn editor_field_slot(
    field_key: &'static str,
    label: String,
    input: &Entity<InputState>,
    right_slot: Option<AnyElement>,
    glass: &GlassTokens,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(glass.text_secondary)
                .child(label),
        )
        .child(
            div()
                .w_full()
                .h(px(35.0))
                .rounded(px(12.0))
                .bg(glass.card_bg)
                .border_1()
                .border_color(glass.hairline_border_strong)
                .pl(px(12.0))
                .pr(px(8.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div().flex_1().min_w_0().child(input_shield(
                        SharedString::from(format!("vault-field-{field_key}")),
                        Input::new(input)
                            .appearance(false)
                            .bordered(false)
                            .focus_bordered(false)
                            .into_any_element(),
                    )),
                )
                .when_some(right_slot, |el, slot| el.child(slot)),
        )
        .into_any_element()
}
