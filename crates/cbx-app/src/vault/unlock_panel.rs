//! Account vault passphrase initialization, unlock form, trusted OS keyring unlock action,
//! and key-mismatch vault reset surface.

use std::rc::Rc;

use cbx_model::VaultUnlockPolicy;
use cbx_ui_primitives::{ThemePalette, input_shield, mono_font_family};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::{VaultCallbacks, VaultUiState};

/// Renders the vault lock or initial passphrase setup card.
pub(super) fn render_locked_card(
    vault_initialized: bool,
    has_passphrase: bool,
    policy: VaultUnlockPolicy,
    supports_trusted_keyring: bool,
    state: &VaultUiState,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    let is_init = !vault_initialized || !has_passphrase;
    let title = if is_init {
        crate::t!("vault.init_title").into_owned()
    } else {
        crate::t!("vault.locked_title").into_owned()
    };
    let hint = if is_init {
        crate::t!("vault.init_hint").into_owned()
    } else {
        crate::t!("vault.unlock_hint").into_owned()
    };
    let btn_label = if is_init {
        crate::t!("vault.create_btn").into_owned()
    } else {
        crate::t!("vault.unlock_btn").into_owned()
    };

    let show_trusted_btn = supports_trusted_keyring
        && (!vault_initialized
            || !has_passphrase
            || policy == VaultUnlockPolicy::TrustedDeviceNoPrompt);
    let on_unlock = Rc::clone(&callbacks.on_unlock_passphrase);
    let on_trusted = Rc::clone(&callbacks.on_unlock_trusted);
    let on_reset = Rc::clone(&callbacks.on_reset_vault);
    let on_toggle_mask = Rc::clone(&callbacks.on_toggle_passphrase_mask);

    div()
        .size_full()
        .rounded(px(12.0))
        .bg(palette.bg_surface)
        .px(px(20.0))
        .py(px(16.0))
        .flex()
        .flex_col()
        .justify_between()
        // Top security status strip
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .size(px(6.0))
                                .rounded(px(999.0))
                                .bg(palette.accent_amber),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_secondary)
                                .child("账号保险箱"),
                        ),
                )
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(palette.bg_elevated)
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .text_color(palette.text_muted)
                        .child("Argon2id · AES-256"),
                ),
        )
        // Center unlock form
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(44.0))
                        .rounded(px(12.0))
                        .bg(palette.accent_amber_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(mono_font_family())
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.accent_amber)
                        .child("KEY"),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(3.0))
                        .child(
                            div()
                                .text_size(px(15.0))
                                .line_height(px(20.0))
                                .font_weight(ui_weight_bold())
                                .text_color(palette.text_primary)
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(15.0))
                                .text_color(palette.text_secondary)
                                .text_center()
                                .child(hint),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .max_w(px(314.0))
                        .h(px(36.0))
                        .rounded(px(9.0))
                        .bg(palette.bg_code)
                        .pl(px(12.0))
                        .pr(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div().flex_1().min_w_0().child(input_shield(
                                "vault-passphrase-shield",
                                Input::new(&state.passphrase_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .into_any_element(),
                            )),
                        )
                        .child(
                            div()
                                .id("vault-unlock-toggle-mask")
                                .cursor_pointer()
                                .flex_shrink_0()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(palette.bg_elevated)
                                .hover(|s| s.bg(palette.bg_hover))
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .text_color(palette.text_muted)
                                .on_click(move |_, win, cx| on_toggle_mask(win, cx))
                                .child(if state.reveal_unlock_passphrase {
                                    crate::t!("vault.hide").into_owned()
                                } else {
                                    crate::t!("vault.show").into_owned()
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(5.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.bg_surface)
                                .font_family(mono_font_family())
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .text_color(palette.text_muted)
                                .child("Enter"),
                        ),
                )
                .when_some(state.unlock_error.clone(), |el, err| {
                    el.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(palette.accent_red)
                            .text_center()
                            .child(err),
                    )
                })
                .child(
                    div()
                        .id("btn-vault-unlock")
                        .cursor_pointer()
                        .w_full()
                        .max_w(px(314.0))
                        .h(px(34.0))
                        .rounded(px(8.0))
                        .bg(palette.accent_blue)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_on_primary)
                        .on_click(move |_, window, cx| on_unlock(window, cx))
                        .child(btn_label),
                ),
        )
        // Bottom secondary action (trusted-device unlock or reset on mismatch)
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .when(show_trusted_btn && !state.unlock_key_mismatch, |el| {
                    el.child(
                        div()
                            .id("btn-vault-trusted-init")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_secondary)
                            .on_click(move |_, window, cx| on_trusted(window, cx))
                            .child(crate::t!("vault.trusted_unlock_btn").into_owned()),
                    )
                })
                .when(
                    !supports_trusted_keyring && !state.unlock_key_mismatch,
                    |el| {
                        el.child(
                            div()
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .text_color(palette.text_muted)
                                .text_center()
                                .child(crate::t!("vault.trusted_unavailable_hint").into_owned()),
                        )
                    },
                )
                .when(state.unlock_key_mismatch, |el| {
                    el.child(
                        div()
                            .id("btn-vault-reset")
                            .cursor_pointer()
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_red)
                            .on_click(move |_, window, cx| on_reset(window, cx))
                            .child(crate::t!("vault.reset_vault_btn").into_owned()),
                    )
                }),
        )
        .into_any_element()
}
