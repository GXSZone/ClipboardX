use std::rc::Rc;

use clipboardx_model::{LayoutSpec, VaultEntry, VaultUnlockPolicy};
use clipboardx_platform::AutofillAction;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, Hsla, div, px};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon, was_blind_drag_consumed};
use crate::theme::glass::with_alpha;
use crate::theme::{GlassTokens, ThemePalette, lerp_hsla, mono_font_family, ui_weight_bold};

use super::{
    VaultCallbacks, capsule_pill, capsule_pill_toggle, liquid_toggle_animated, motion,
    primary_cta_hover_bg, vault_badge_gradient, vault_glass, vault_title_monogram,
};

/// Renders the unlocked credential detail card inside the right floating glass island.
pub(crate) fn render_entry_detail_card(
    entry: &VaultEntry,
    policy: VaultUnlockPolicy,
    reveal_password: bool,
    confirm_delete: bool,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    let glass = vault_glass(palette);
    let subtitle_text = if policy == VaultUnlockPolicy::TrustedDeviceNoPrompt {
        t!("vault.trusted_active_hint").to_string()
    } else {
        t!("vault.sqlcipher_local_sub").to_string()
    };

    let mask_str = if reveal_password {
        entry.password.clone()
    } else {
        "•".repeat(entry.password.chars().count().clamp(8, 16))
    };

    let monogram = vault_title_monogram(&entry.title);
    let badge_grad = vault_badge_gradient(&entry.title, palette);
    let detail_motion = motion::sample_detail_motion(entry.id, entry.auto_submit);
    let cta_hover = primary_cta_hover_bg(&glass);

    let on_autofill_full = Rc::clone(&callbacks.on_autofill);
    let on_autofill_user = Rc::clone(&callbacks.on_autofill);
    let on_autofill_pass = Rc::clone(&callbacks.on_autofill);
    let entry_full = entry.clone();
    let entry_user = entry.clone();
    let entry_pass = entry.clone();

    let on_edit = Rc::clone(&callbacks.on_edit_entry);
    let entry_edit = entry.clone();
    let on_delete = Rc::clone(&callbacks.on_delete_entry);
    let entry_id = entry.id;
    let on_lock = Rc::clone(&callbacks.on_lock);
    let on_reveal = Rc::clone(&callbacks.on_toggle_reveal);
    let on_toggle_submit = Rc::clone(&callbacks.on_toggle_entry_submit);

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
        .gap(px(11.0))
        .when(detail_motion.is_animating, |el| {
            el.child(motion::vsync_frame_driver())
        })
        // Identity header: 38×38 r=12 gradient monogram + 14px Bold title + local-only green pill
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(11.0))
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .size(px(38.0))
                                .rounded(px(12.0))
                                .bg(badge_grad)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(mono_font_family())
                                .text_size(px(14.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(gpui_kit::rgb(0xFFFFFF))
                                .child(monogram),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(14.0))
                                        .line_height(px(19.0))
                                        .font_weight(ui_weight_bold())
                                        .text_color(glass.text_strong)
                                        .truncate()
                                        .child(entry.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .line_height(px(14.0))
                                        .text_color(glass.text_muted)
                                        .truncate()
                                        .child(subtitle_text),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(9.0))
                        .py(px(3.5))
                        .rounded(px(999.0))
                        .bg(glass.status_green_bg)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .size(px(6.0))
                                .rounded(px(999.0))
                                .bg(glass.status_green_dot),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .line_height(px(14.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.status_green_text)
                                .child(t!("vault.local_only_badge").to_string()),
                        ),
                ),
        )
        // Divided dual-slot white card (r=14, 2 rows h=40 + 1px hairline divider + r=999 gray pills)
        .child(
            div()
                .w_full()
                .rounded(px(LayoutSpec::CARD_RADIUS))
                .bg(glass.card_bg)
                .border_1()
                .border_color(glass.hairline_border)
                .overflow_hidden()
                .flex()
                .flex_col()
                // Row 1: Username
                .child(
                    div()
                        .w_full()
                        .h(px(40.0))
                        .pl(px(14.0))
                        .pr(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .min_w(px(28.0))
                                .flex_shrink_0()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.text_muted)
                                .child(t!("vault.username_label").to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_font_family())
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_body)
                                .truncate()
                                .child(entry.username.clone()),
                        )
                        .child(capsule_pill(
                            "vault-copy-user",
                            t!("vault.fill_username").to_string(),
                            &glass,
                            move |_, _| {
                                on_autofill_user(entry_user.clone(), AutofillAction::UsernameOnly);
                            },
                        )),
                )
                // 1px divider
                .child(div().w_full().h(px(1.0)).bg(glass.divider))
                // Row 2: Password
                .child(
                    div()
                        .w_full()
                        .h(px(40.0))
                        .pl(px(14.0))
                        .pr(px(10.0))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .min_w(px(28.0))
                                .flex_shrink_0()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.text_muted)
                                .child(t!("vault.password_label").to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_font_family())
                                .text_size(px(if reveal_password { 11.5 } else { 13.0 }))
                                .line_height(px(18.0))
                                .font_weight(if reveal_password {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::BOLD
                                })
                                .text_color(if reveal_password {
                                    glass.text_body
                                } else {
                                    glass.text_secondary
                                })
                                .truncate()
                                .child(mask_str),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .flex_shrink_0()
                                .child(capsule_pill_toggle(
                                    "vault-reveal-pw",
                                    if reveal_password {
                                        t!("vault.hide").to_string()
                                    } else {
                                        t!("vault.show").to_string()
                                    },
                                    reveal_password,
                                    &glass,
                                    move |_, cx| on_reveal(cx),
                                ))
                                .child(capsule_pill(
                                    "vault-copy-pass",
                                    t!("vault.fill_password").to_string(),
                                    &glass,
                                    move |_, _| {
                                        on_autofill_pass(
                                            entry_pass.clone(),
                                            AutofillAction::PasswordOnly,
                                        );
                                    },
                                )),
                        ),
                ),
        )
        // Autofill sequence preview card (r=14 tinted glass + 32×18 liquid toggle + 4 capsule steps)
        .child(
            div()
                .id("vault-auto-submit-row")
                .cursor_pointer()
                .w_full()
                .rounded(px(LayoutSpec::CARD_RADIUS))
                .bg(glass.card_bg_tinted)
                .border_1()
                .border_color(glass.hairline_border)
                .pt(px(10.0))
                .px(px(14.0))
                .pb(px(11.0))
                .on_click(move |_, _, cx| on_toggle_submit(entry_id, cx))
                .flex()
                .flex_col()
                .gap(px(9.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_secondary)
                                .truncate()
                                .child(t!("vault.autofill_seq_title").to_string()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .line_height(px(14.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(glass.text_body)
                                        .child(t!("vault.auto_enter_short").to_string()),
                                )
                                .child(liquid_toggle_animated(
                                    detail_motion.toggle_progress,
                                    &glass,
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(sequence_step_pill(
                            t!("vault.username_label").to_string(),
                            false,
                            false,
                            detail_motion.step_pulses[0],
                            &glass,
                        ))
                        .child(app_icon(
                            AppIcon::ChevronRight,
                            11.0,
                            lerp_hsla(
                                glass.text_subtle,
                                glass.accent_text,
                                detail_motion.step_pulses[0] * 0.65,
                            ),
                        ))
                        .child(sequence_step_pill(
                            "Tab".to_owned(),
                            true,
                            false,
                            detail_motion.step_pulses[1],
                            &glass,
                        ))
                        .child(app_icon(
                            AppIcon::ChevronRight,
                            11.0,
                            lerp_hsla(
                                glass.text_subtle,
                                glass.accent_text,
                                detail_motion.step_pulses[1] * 0.65,
                            ),
                        ))
                        .child(sequence_step_pill(
                            t!("vault.password_label").to_string(),
                            false,
                            false,
                            detail_motion.step_pulses[2],
                            &glass,
                        ))
                        .child(app_icon(
                            AppIcon::ChevronRight,
                            11.0,
                            lerp_hsla(
                                glass.text_subtle,
                                glass.accent_text,
                                detail_motion.step_pulses[2] * 0.65,
                            ),
                        ))
                        .child(sequence_step_pill(
                            "Enter ↵".to_owned(),
                            true,
                            entry.auto_submit,
                            detail_motion.step_pulses[3],
                            &glass,
                        )),
                ),
        )
        // Optional note line
        .when(!entry.note.trim().is_empty(), |el| {
            let note_line = format!("{}: {}", t!("preview.alias"), entry.note.trim());
            el.child(
                div()
                    .w_full()
                    .px(px(2.0))
                    .text_size(px(10.0))
                    .line_height(px(14.0))
                    .text_color(glass.text_muted)
                    .truncate()
                    .child(note_line),
            )
        })
        .child(div().flex_1())
        // Bottom recessed floating action dock + 3D blue gradient primary autofill CTA
        .child(
            div()
                .w_full()
                .h(px(31.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .h(px(29.0))
                        .rounded(px(999.0))
                        .bg(glass.recessed_dock_bg)
                        .px(px(4.0))
                        .py(px(3.0))
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(dock_action_btn(
                            "vault-edit-btn",
                            AppIcon::Edit,
                            t!("preview.edit").to_string(),
                            glass.text_body,
                            glass.pill_thumb_bg,
                            false,
                            move |window, cx| on_edit(entry_edit.clone(), window, cx),
                        ))
                        .child(dock_action_btn(
                            "vault-lock-btn",
                            AppIcon::Lock,
                            t!("settings.vault_privacy.lock_now").to_string(),
                            glass.text_body,
                            glass.pill_thumb_bg,
                            false,
                            move |window, cx| on_lock(window, cx),
                        ))
                        .child(dock_action_btn(
                            "vault-del-btn",
                            AppIcon::Trash,
                            if confirm_delete {
                                t!("vault.confirm_delete").to_string()
                            } else {
                                t!("preview.delete").to_string()
                            },
                            glass.danger_text,
                            with_alpha(palette.accent_red, 0.14),
                            confirm_delete,
                            move |_, cx| on_delete(entry_id, cx),
                        )),
                )
                .child(
                    div()
                        .id("vault-autofill-cta")
                        .cursor_pointer()
                        .flex_shrink_0()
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
                        .gap(px(6.0))
                        .on_click(move |_, _, _| {
                            if !was_blind_drag_consumed() {
                                on_autofill_full(entry_full.clone(), AutofillAction::FullSequence);
                            }
                        })
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.accent_on_primary)
                                .child(t!("vault.autofill_short").to_string()),
                        )
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(with_alpha(glass.accent_on_primary, 0.85))
                                .child("↵"),
                        ),
                ),
        )
        .into_any_element()
}

fn sequence_step_pill(
    label: String,
    mono: bool,
    highlighted: bool,
    pulse: f32,
    glass: &GlassTokens,
) -> AnyElement {
    let p = pulse.clamp(0.0, 1.0);
    let base_bg = if highlighted {
        glass.accent_soft_bg
    } else {
        glass.card_bg
    };
    let bg = if p > 0.01 {
        let target = if highlighted {
            glass.accent_soft_border
        } else {
            glass.accent_soft_bg
        };
        lerp_hsla(base_bg, target, p * 0.65)
    } else {
        base_bg
    };
    let border = if p > 0.01 {
        lerp_hsla(glass.hairline_border_strong, glass.accent_soft_border, p)
    } else if highlighted {
        gpui_kit::transparent_black()
    } else {
        glass.hairline_border_strong
    };
    let base_fg = if highlighted {
        glass.accent_text
    } else {
        glass.text_body
    };
    let fg = if p > 0.01 && !highlighted {
        lerp_hsla(base_fg, glass.accent_text, p * 0.85)
    } else {
        base_fg
    };

    div()
        .px(px(11.0))
        .py(px(4.0))
        .when(p > 0.02, |el| el.mb(px((p * 1.5).min(1.5))))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .when(mono, |el| el.font_family(mono_font_family()))
        .text_size(px(10.5))
        .line_height(px(14.0))
        .font_weight(if highlighted || p > 0.35 {
            ui_weight_bold()
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .child(label)
        .into_any_element()
}

fn dock_action_btn(
    id: &'static str,
    icon: AppIcon,
    label: String,
    fg: Hsla,
    hover_bg: Hsla,
    active_bg: bool,
    on_click: impl Fn(&mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .h(px(23.0))
        .px(px(9.0))
        .rounded(px(999.0))
        .bg(if active_bg {
            hover_bg
        } else {
            gpui_kit::transparent_black()
        })
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.76))
        .flex()
        .items_center()
        .gap(px(4.0))
        .on_click(move |_, window, cx| {
            if !was_blind_drag_consumed() {
                on_click(window, cx);
            }
        })
        .child(app_icon(icon, 11.5, fg))
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .font_weight(if active_bg {
                    ui_weight_bold()
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(fg)
                .child(label),
        )
        .into_any_element()
}
