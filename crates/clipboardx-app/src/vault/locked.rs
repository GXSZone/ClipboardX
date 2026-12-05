use std::rc::Rc;

use clipboardx_model::{LayoutSpec, VaultUnlockPolicy};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, BoxShadow, FontWeight, div, point, px};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon, input_shield};
use crate::theme::glass::with_alpha;
use crate::theme::{ThemePalette, mono_font_family, ui_weight_bold};

use super::{VaultCallbacks, VaultUiState, primary_cta_hover_bg, vault_glass};

/// Resolves whether the secondary trusted-keyring unlock button should appear on the lock card.
///
/// Strictly driven by the runtime OS credential-store capability probe (`supports_trusted_keyring`,
/// LESSONS #4/#5) and suppressed while a key mismatch requires explicit vault reset.
pub(crate) const fn should_show_trusted_unlock_button(
    vault_initialized: bool,
    has_passphrase: bool,
    policy: VaultUnlockPolicy,
    supports_trusted_keyring: bool,
    unlock_key_mismatch: bool,
) -> bool {
    supports_trusted_keyring
        && !unlock_key_mismatch
        && (!vault_initialized
            || !has_passphrase
            || matches!(policy, VaultUnlockPolicy::TrustedDeviceNoPrompt))
}

/// Renders the Liquid Glass v2 vault lock or initial master passphrase setup card.
pub(crate) fn render_locked_card(
    vault_initialized: bool,
    has_passphrase: bool,
    policy: VaultUnlockPolicy,
    supports_trusted_keyring: bool,
    state: &VaultUiState,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    let glass = vault_glass(palette);
    let is_init = !vault_initialized || !has_passphrase;
    let title = if is_init {
        t!("vault.init_title").to_string()
    } else {
        t!("vault.locked_title").to_string()
    };
    let hint = if is_init {
        t!("vault.init_hint").to_string()
    } else {
        t!("vault.unlock_hint").to_string()
    };
    let btn_label = if is_init {
        t!("vault.create_btn").to_string()
    } else {
        t!("vault.unlock_btn").to_string()
    };

    let show_trusted_btn = should_show_trusted_unlock_button(
        vault_initialized,
        has_passphrase,
        policy,
        supports_trusted_keyring,
        state.unlock_key_mismatch,
    );

    let on_unlock = Rc::clone(&callbacks.on_unlock_passphrase);
    let on_trusted = Rc::clone(&callbacks.on_unlock_trusted);
    let on_reset = Rc::clone(&callbacks.on_reset_vault);
    let on_toggle_mask = Rc::clone(&callbacks.on_toggle_passphrase_mask);
    let cta_hover = primary_cta_hover_bg(&glass);

    let lock_badge_shadows = vec![
        BoxShadow {
            color: glass.cta_shadow_color,
            offset: point(px(0.0), px(10.0)),
            blur_radius: px(22.0),
            spread_radius: px(-4.0),
            inset: false,
        },
        BoxShadow {
            color: glass.cta_inset_highlight,
            offset: point(px(0.0), px(1.5)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: true,
        },
    ];

    div()
        .id("vault-locked-scroll")
        .size_full()
        .rounded(px(LayoutSpec::RIGHT_SURFACE_RADIUS))
        .bg(glass.island_right_bg)
        .border_1()
        .border_color(glass.island_right_border)
        .shadow(glass.island_card_shadow())
        .overflow_y_scroll()
        .px(px(20.0))
        .py(px(14.0))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(10.0))
        // Top security status strip
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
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
                                .text_size(px(12.0))
                                .line_height(px(16.5))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.text_strong)
                                .child(t!("vault.vault_name").to_string()),
                        ),
                )
                .child(
                    div()
                        .px(px(9.0))
                        .py(px(3.0))
                        .rounded(px(999.0))
                        .bg(glass.close_btn_bg)
                        .font_family(mono_font_family())
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_muted)
                        .child("Argon2id · AES-256"),
                ),
        )
        // Center unlock column (62×62 r=20 blue gradient lock emblem + focused capsule + primary CTA)
        .child(
            div()
                .w_full()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(62.0))
                        .rounded(px(20.0))
                        .bg(glass.primary_cta_bg())
                        .border_1()
                        .border_color(glass.cta_border)
                        .shadow(lock_badge_shadows)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(app_icon(AppIcon::Lock, 28.0, glass.accent_on_primary)),
                )
                .child(
                    div()
                        .w_full()
                        .max_w(px(300.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(18.0))
                                .line_height(px(22.5))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.text_strong)
                                .text_center()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(15.5))
                                .text_color(glass.text_secondary)
                                .text_center()
                                .child(hint),
                        ),
                )
                // Focused passphrase capsule (h=40, r=999, 1.5px blue border + focus glow)
                .child(
                    div()
                        .w_full()
                        .max_w(px(300.0))
                        .h(px(40.0))
                        .rounded(px(999.0))
                        .bg(glass.search_bg_focused)
                        .border(px(1.5))
                        .border_color(glass.search_border_focused)
                        .shadow(glass.search_capsule_shadow(true))
                        .pl(px(14.0))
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
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(999.0))
                                .bg(if state.reveal_unlock_passphrase {
                                    glass.accent_soft_bg
                                } else {
                                    glass.close_btn_bg
                                })
                                .hover(|s| {
                                    s.bg(if state.reveal_unlock_passphrase {
                                        glass.accent_soft_border
                                    } else {
                                        glass.close_btn_hover_bg
                                    })
                                })
                                .active(|s| s.opacity(0.76))
                                .text_size(px(10.0))
                                .line_height(px(13.5))
                                .font_weight(ui_weight_bold())
                                .text_color(if state.reveal_unlock_passphrase {
                                    glass.accent_text
                                } else {
                                    glass.text_body
                                })
                                .on_click(move |_, win, cx| on_toggle_mask(win, cx))
                                .child(if state.reveal_unlock_passphrase {
                                    t!("vault.hide").to_string()
                                } else {
                                    t!("vault.show").to_string()
                                }),
                        ),
                )
                .when_some(state.unlock_error.clone(), |el, err| {
                    el.child(
                        div()
                            .w_full()
                            .max_w(px(300.0))
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.danger_text)
                            .text_center()
                            .child(err),
                    )
                })
                // Primary 3D gradient unlock CTA (h=36, r=999)
                .child(
                    div()
                        .id("btn-vault-unlock")
                        .cursor_pointer()
                        .w_full()
                        .max_w(px(300.0))
                        .h(px(36.0))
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
                        .on_click(move |_, window, cx| on_unlock(window, cx))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.accent_on_primary)
                                .child(btn_label),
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
                )
                // Capability-gated secondary white capsule (OS keyring unlock) or mismatch reset
                .when(show_trusted_btn, |el| {
                    el.child(
                        div()
                            .id("btn-vault-trusted-init")
                            .cursor_pointer()
                            .w_full()
                            .max_w(px(300.0))
                            .h(px(36.0))
                            .rounded(px(999.0))
                            .bg(glass.card_bg_subtle)
                            .border_1()
                            .border_color(glass.hairline_border_strong)
                            .hover(|s| s.bg(glass.card_bg))
                            .active(|s| s.opacity(0.84))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .on_click(move |_, window, cx| on_trusted(window, cx))
                            .child(app_icon(AppIcon::Key, 13.0, glass.accent_text))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.accent_text)
                                    .child(t!("vault.unlock_with_keyring_hint").to_string()),
                            ),
                    )
                })
                .when(
                    !supports_trusted_keyring && !state.unlock_key_mismatch,
                    |el| {
                        el.child(
                            div()
                                .w_full()
                                .max_w(px(300.0))
                                .text_size(px(10.0))
                                .line_height(px(14.0))
                                .text_color(glass.text_muted)
                                .text_center()
                                .child(t!("vault.trusted_unavailable_hint").to_string()),
                        )
                    },
                )
                .when(state.unlock_key_mismatch, |el| {
                    el.child(
                        div()
                            .id("btn-vault-reset")
                            .cursor_pointer()
                            .w_full()
                            .max_w(px(300.0))
                            .h(px(36.0))
                            .rounded(px(999.0))
                            .bg(with_alpha(palette.accent_red, 0.10))
                            .border_1()
                            .border_color(with_alpha(palette.accent_red, 0.28))
                            .hover(|s| s.bg(with_alpha(palette.accent_red, 0.16)))
                            .active(|s| s.opacity(0.82))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.danger_text)
                            .on_click(move |_, window, cx| on_reset(window, cx))
                            .child(t!("vault.reset_vault_btn").to_string()),
                    )
                }),
        )
        .into_any_element()
}
