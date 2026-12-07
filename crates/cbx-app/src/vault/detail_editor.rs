//! Right-side credential detail card (with on-demand password reveal, single-field paste,
//! full autofill sequence, two-step delete confirmation, and vault lock) and inline
//! credential creation/editing form with live strength meter and strong password generator.

use std::rc::Rc;

use cbx_model::{VaultEntryId, VaultRowMeta, VaultUnlockPolicy};
use cbx_platform_bundle::AutofillAction;
use cbx_ui_primitives::{ThemePalette, mono_font_family, was_blind_drag_consumed};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Div, FontWeight, Hsla, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::list_pane::{
    detail_field_well_row, editor_field_row, editor_footer_btn, footer_danger_link, footer_link,
    inline_field_pill, mini_toggle, mono_value_label, small_pill, step_arrow, step_chip,
    vault_badge_colors,
};
use super::{
    VaultCallbacks, VaultEntryActionCb, VaultUiState, evaluate_password_strength,
    vault_title_monogram,
};

const MASKED_PASSWORD_DOTS: &str = "••••••••••••";

/// Renders the unlocked credential detail card consuming password-free metadata and an optional
/// on-demand decrypted password slice.
pub(super) fn render_entry_detail_card(
    entry: &VaultRowMeta,
    policy: VaultUnlockPolicy,
    reveal_password: bool,
    revealed_password: Option<&str>,
    confirm_delete: bool,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    let status_text = if policy == VaultUnlockPolicy::TrustedDeviceNoPrompt {
        "信任本机"
    } else {
        "已解锁"
    };
    let mask_str = match (reveal_password, revealed_password) {
        (true, Some(pw)) => pw.to_owned(),
        _ => MASKED_PASSWORD_DOTS.to_owned(),
    };

    let monogram = vault_title_monogram(&entry.title);
    let (badge_bg, badge_fg) = vault_badge_colors(&entry.title, palette);

    let entry_id = entry.id;
    let on_autofill_full = Rc::clone(&callbacks.on_autofill);
    let on_autofill_user = Rc::clone(&callbacks.on_autofill);
    let on_autofill_pass = Rc::clone(&callbacks.on_autofill);
    let on_edit = Rc::clone(&callbacks.on_edit_entry);
    let on_delete = Rc::clone(&callbacks.on_delete_entry);
    let on_lock = Rc::clone(&callbacks.on_lock);
    let on_reveal = Rc::clone(&callbacks.on_toggle_reveal);
    let on_toggle_submit = Rc::clone(&callbacks.on_toggle_entry_submit);

    let user_val = mono_value_label(entry.username.clone(), 11.0, false, palette);
    let pass_val = mono_value_label(mask_str, 12.0, true, palette);
    let sec_fg = palette.text_secondary;
    let mut_fg = palette.text_muted;

    let copy_user = small_pill(
        "vault-copy-user",
        "填账号".into(),
        sec_fg,
        palette,
        move |_, _| on_autofill_user(entry_id, AutofillAction::UsernameOnly),
    );
    let reveal_lbl = if reveal_password {
        crate::t!("vault.hide").into_owned()
    } else {
        crate::t!("vault.show").into_owned()
    };
    let rev_btn = small_pill(
        "vault-reveal-pw",
        reveal_lbl,
        mut_fg,
        palette,
        move |_, cx| on_reveal(cx),
    );
    let copy_pass = small_pill(
        "vault-copy-pass",
        "填密码".into(),
        sec_fg,
        palette,
        move |_, _| on_autofill_pass(entry_id, AutofillAction::PasswordOnly),
    );

    let user_row = detail_field_well_row("账号", 8.0, user_val, vec![copy_user], palette);
    let pass_row = detail_field_well_row("密码", 6.0, pass_val, vec![rev_btn, copy_pass], palette);
    let del_lbl = if confirm_delete {
        crate::t!("vault.confirm_delete").into_owned()
    } else {
        crate::t!("preview.delete").into_owned()
    };
    let edit_lbl = crate::t!("preview.edit").into_owned();
    let lock_lbl = crate::t!("vault.lock_btn").into_owned();

    div()
        .size_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .overflow_hidden()
        .pt(px(15.0))
        .px(px(16.0))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(11.0))
        .child(render_detail_header(
            &entry.title,
            monogram,
            badge_bg,
            badge_fg,
            status_text,
            palette,
        ))
        .child(
            div()
                .w_full()
                .rounded(px(10.0))
                .bg(palette.bg_code)
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(user_row)
                .child(pass_row),
        )
        .child(render_autofill_sequence_card(
            entry_id,
            entry.auto_submit,
            palette,
            on_toggle_submit,
        ))
        .when(!entry.note.trim().is_empty(), |el| {
            el.child(render_note_row(entry.note.trim(), palette))
        })
        .child(div().flex_1())
        .child(
            h_between(8.0)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.0))
                        .child(footer_link(
                            "vault-edit-btn",
                            edit_lbl,
                            palette,
                            move |w, cx| {
                                on_edit(entry_id, w, cx);
                            },
                        ))
                        .child(footer_link(
                            "vault-lock-btn",
                            lock_lbl,
                            palette,
                            move |w, cx| {
                                on_lock(w, cx);
                            },
                        ))
                        .child(footer_danger_link(
                            "vault-del-btn",
                            del_lbl,
                            confirm_delete,
                            palette,
                            move |_, cx| on_delete(entry_id, cx),
                        )),
                )
                .child(render_autofill_cta_btn(entry_id, palette, on_autofill_full)),
        )
        .into_any_element()
}

fn render_note_row(note: &str, palette: &ThemePalette) -> AnyElement {
    div()
        .px(px(2.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(10.0))
                .line_height(px(14.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child("备注"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(10.0))
                .line_height(px(14.0))
                .text_color(palette.text_secondary)
                .truncate()
                .child(note.to_owned()),
        )
        .into_any_element()
}

fn render_autofill_cta_btn(
    entry_id: VaultEntryId,
    palette: &ThemePalette,
    on_autofill: Rc<dyn Fn(VaultEntryId, AutofillAction)>,
) -> AnyElement {
    div()
        .id("vault-autofill-cta")
        .cursor_pointer()
        .flex_shrink_0()
        .px(px(13.0))
        .py(px(5.0))
        .rounded(px(7.0))
        .bg(palette.accent_blue)
        .flex()
        .items_center()
        .gap(px(6.0))
        .on_click(move |_, _, _| {
            if !was_blind_drag_consumed() {
                on_autofill(entry_id, AutofillAction::FullSequence);
            }
        })
        .child(
            div()
                .text_size(px(11.0))
                .line_height(px(15.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_on_primary)
                .child(crate::t!("footer.autofill").into_owned()),
        )
        .child(
            div()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(gpui_kit::hsla(0.0, 0.0, 1.0, 0.2))
                .font_family(mono_font_family())
                .text_size(px(9.0))
                .line_height(px(12.0))
                .text_color(palette.accent_on_primary)
                .child("Enter"),
        )
        .into_any_element()
}

fn render_detail_header(
    title: &str,
    monogram: String,
    badge_bg: Hsla,
    badge_fg: Hsla,
    status_pill_text: &'static str,
    palette: &ThemePalette,
) -> AnyElement {
    let badge = div()
        .size(px(34.0))
        .rounded(px(9.0))
        .bg(badge_bg)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .font_family(mono_font_family())
        .text_size(px(12.0))
        .font_weight(FontWeight::BOLD)
        .text_color(badge_fg)
        .child(monogram);

    let title_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(14.0))
                .line_height(px(18.0))
                .font_weight(ui_weight_bold())
                .text_color(palette.text_primary)
                .truncate()
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .text_color(palette.text_muted)
                .child("SQLCipher 信封加密 · 本地离线"),
        );

    let status_pill = div()
        .flex_shrink_0()
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(999.0))
        .bg(palette.accent_green_soft)
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .size(px(6.0))
                .rounded(px(999.0))
                .bg(palette.accent_green),
        )
        .child(
            div()
                .text_size(px(9.0))
                .line_height(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_green)
                .child(status_pill_text),
        );

    h_between(10.0)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_w_0()
                .flex_1()
                .child(badge)
                .child(title_col),
        )
        .child(status_pill)
        .into_any_element()
}

fn render_autofill_sequence_card(
    entry_id: VaultEntryId,
    auto_submit: bool,
    palette: &ThemePalette,
    on_toggle_submit: VaultEntryActionCb,
) -> AnyElement {
    let (enter_bg, enter_fg) = if auto_submit {
        (palette.accent_blue_soft, palette.accent_blue)
    } else {
        (palette.bg_elevated, palette.text_muted)
    };
    let elev = palette.bg_elevated;

    div()
        .id("vault-auto-submit-row")
        .cursor_pointer()
        .w_full()
        .rounded(px(9.0))
        .bg(palette.bg_code)
        .px(px(11.0))
        .py(px(9.0))
        .on_click(move |_, _, cx| on_toggle_submit(entry_id, cx))
        .flex()
        .flex_col()
        .gap(px(7.0))
        .child(
            h_between(6.0)
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .child("连填序列预览 · 完成后自动还原剪贴板"),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .text_color(palette.text_muted)
                                .child("自动回车"),
                        )
                        .child(mini_toggle(auto_submit, palette)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(step_chip("账号", false, elev, palette.text_primary))
                .child(step_arrow(palette))
                .child(step_chip("Tab", true, elev, palette.text_secondary))
                .child(step_arrow(palette))
                .child(step_chip("密码", false, elev, palette.text_primary))
                .child(step_arrow(palette))
                .child(step_chip("Enter", true, enter_bg, enter_fg)),
        )
        .into_any_element()
}

/// Renders the inline credential creation/editing form with live strength meter and generator.
pub(super) fn render_editor_card(
    state: &VaultUiState,
    password_value: &str,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    let heading = if state.editing_id.is_some() {
        crate::t!("vault.edit_title").into_owned()
    } else {
        crate::t!("vault.new_title").into_owned()
    };

    let (strength_segs, strength_label) = evaluate_password_strength(password_value);
    let pw_len = password_value.chars().count();
    let strength_color = match strength_segs {
        4 => palette.accent_green,
        3 => palette.accent_blue,
        2 => palette.accent_amber,
        1 => palette.accent_red,
        _ => palette.text_muted,
    };
    let strength_text = if pw_len > 0 {
        format!("{strength_label} · {pw_len} 位")
    } else {
        "支持一键生成 16 位强密码".to_owned()
    };

    let on_save = Rc::clone(&callbacks.on_save_editor);
    let on_cancel = Rc::clone(&callbacks.on_cancel_editor);
    let on_cancel_top = Rc::clone(&callbacks.on_cancel_editor);
    let on_toggle = Rc::clone(&callbacks.on_toggle_editor_submit);
    let on_gen = Rc::clone(&callbacks.on_generate_password);
    let on_mask = Rc::clone(&callbacks.on_toggle_editor_pass_mask);

    let mask_lbl = if state.reveal_editor_password {
        crate::t!("vault.hide").into_owned()
    } else {
        crate::t!("vault.show").into_owned()
    };
    let gen_lbl = crate::t!("vault.generate_pw").into_owned();
    let pass_actions = div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .flex_shrink_0()
        .child(inline_field_pill(
            "vault-gen-strong-pw",
            gen_lbl,
            true,
            palette,
            move |w, cx| on_gen(w, cx),
        ))
        .child(inline_field_pill(
            "vault-editor-toggle-mask",
            mask_lbl,
            false,
            palette,
            move |w, cx| on_mask(w, cx),
        ))
        .into_any_element();

    let header_right = if let Some(err) = &state.editor_error {
        div()
            .text_size(px(10.0))
            .text_color(palette.accent_red)
            .child(err.clone())
            .into_any_element()
    } else {
        div()
            .id("vault-editor-esc-top")
            .cursor_pointer()
            .text_size(px(10.0))
            .line_height(px(13.0))
            .text_color(palette.text_muted)
            .hover(|s| s.text_color(palette.text_primary))
            .on_click(move |_, _, cx| on_cancel_top(cx))
            .child("Esc 取消")
            .into_any_element()
    };

    let cancel_lbl = crate::t!("vault.cancel_btn").into_owned();
    let save_lbl = crate::t!("vault.save_btn").into_owned();

    div()
        .size_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .pt(px(14.0))
        .px(px(16.0))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            h_between(8.0)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .size(px(7.0))
                                .rounded(px(999.0))
                                .bg(palette.accent_amber),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .line_height(px(17.0))
                                .font_weight(ui_weight_bold())
                                .text_color(palette.text_primary)
                                .child(heading),
                        ),
                )
                .child(header_right),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(editor_field_row("标题", &state.title_input, None, palette))
                .child(editor_field_row("账号", &state.user_input, None, palette))
                .child(editor_field_row(
                    "密码",
                    &state.pass_input,
                    Some(pass_actions),
                    palette,
                ))
                .child(render_strength_meter(
                    strength_segs,
                    strength_color,
                    strength_text,
                    palette,
                ))
                .child(editor_field_row("备注", &state.note_input, None, palette)),
        )
        .child(div().flex_1())
        .child(
            h_between(8.0)
                .child(
                    div()
                        .id("vault-editor-auto-submit")
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .on_click(move |_, _, cx| on_toggle(cx))
                        .child(mini_toggle(state.editor_auto_submit, palette))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .text_color(palette.text_secondary)
                                .child("连填后自动回车"),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(editor_footer_btn(
                            "vault-editor-cancel",
                            cancel_lbl,
                            false,
                            palette,
                            move |_, cx| on_cancel(cx),
                        ))
                        .child(editor_footer_btn(
                            "vault-editor-save",
                            save_lbl,
                            true,
                            palette,
                            move |w, cx| on_save(w, cx),
                        )),
                ),
        )
        .into_any_element()
}

fn render_strength_meter(
    segs: u8,
    color: Hsla,
    label: String,
    palette: &ThemePalette,
) -> AnyElement {
    let bars = div()
        .flex_1()
        .flex()
        .items_center()
        .gap(px(4.0))
        .children((1..=4u8).map(|idx| {
            let seg_bg = if idx <= segs {
                color
            } else {
                palette.bg_elevated
            };
            div().flex_1().h(px(4.0)).rounded(px(999.0)).bg(seg_bg)
        }));
    div()
        .w_full()
        .px(px(2.0))
        .pb(px(2.0))
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(bars)
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(9.0))
                .line_height(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(label),
        )
        .into_any_element()
}

fn h_between(gap_px: f32) -> Div {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(gap_px))
}
