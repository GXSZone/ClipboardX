//! Account vault passphrase initialization, central lock-screen unlock island,
//! capability-gated OS keyring unlock shortcut, and key-mismatch reset recovery surface.

use std::rc::Rc;

use cbx_model::{LayoutSpec, VaultUnlockPolicy};
use cbx_ui_primitives::{
    AppIcon, KitIcon, ThemePalette, app_icon, input_shield, kit_icon, mono_font_family,
    reset_blind_drag_click_guard, spx, was_blind_drag_consumed,
};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, MouseButton, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::{VaultAction, VaultActionHandler, VaultUiState, is_english_locale};

/// Properties governing the vault lock and passphrase initialization surface.
#[derive(Clone, Copy, Debug)]
pub(super) struct LockedCardProps {
    pub vault_initialized: bool,
    pub has_passphrase: bool,
    pub policy: VaultUnlockPolicy,
    pub supports_trusted_keyring: bool,
    pub ui_scale: f32,
}

/// Renders the borderless vault lock screen featuring the central cool-gray unlock island,
/// pure-white passphrase field, primary unlock CTA, and capability-driven keyring or reset actions.
pub(super) fn render_locked_card(
    props: LockedCardProps,
    state: &VaultUiState,
    palette: &ThemePalette,
    on_action: &VaultActionHandler,
) -> AnyElement {
    let s = props.ui_scale;
    let _ = props.policy;
    let is_init = !props.vault_initialized || !props.has_passphrase;

    let title = if is_init {
        crate::t!("vault.init_title").into_owned()
    } else {
        crate::t!("vault.unlock_island_title").into_owned()
    };
    let hint = if is_init {
        crate::t!("vault.init_hint").into_owned()
    } else {
        crate::t!("vault.unlock_hint").into_owned()
    };
    let btn_label = if is_init {
        crate::t!("vault.create_btn").into_owned()
    } else {
        crate::t!("vault.unlock_now_btn").into_owned()
    };

    let show_trusted_shortcut =
        props.supports_trusted_keyring && props.vault_initialized && !state.unlock_key_mismatch;
    let footer_security_note = if is_english_locale() {
        "Offline zero-upload · Secret buffers wiped via Zeroizing"
    } else {
        "离线零上传 · 密钥内存经 Zeroizing 自动擦除"
    };

    let on_unlock = Rc::clone(on_action);
    let on_trusted = Rc::clone(on_action);
    let on_reset = Rc::clone(on_action);
    let on_toggle_mask = Rc::clone(on_action);

    let eye_icon = if state.reveal_unlock_passphrase {
        KitIcon::EyeOff
    } else {
        KitIcon::Eye
    };

    let top_status_row = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_end()
        .child(
            div()
                .rounded(px(spx(s, 6.0)))
                .py(px(spx(s, 3.0)))
                .px(px(spx(s, 8.0)))
                .bg(palette.accent_amber_soft)
                .text_size(px(spx(s, 9.5)))
                .line_height(px(spx(s, 13.5)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_amber_ink)
                .child(crate::t!("vault.status_locked_pill").into_owned()),
        );

    let passphrase_box = div()
        .w_full()
        .h(px(spx(s, 36.0)))
        .rounded(px(spx(s, 9.0)))
        .bg(palette.bg_subcard)
        .pl(px(spx(s, 12.0)))
        .pr(px(spx(s, 10.0)))
        .flex()
        .items_center()
        .gap(px(spx(s, 6.0)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(mono_font_family())
                .text_size(px(spx(s, 12.0)))
                .line_height(px(spx(s, 16.0)))
                .child(input_shield(
                    "vault-passphrase-shield",
                    Input::new(&state.passphrase_input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .text_size(px(spx(s, 12.0)))
                        .into_any_element(),
                )),
        )
        .child(
            div()
                .id("vault-unlock-toggle-mask")
                .cursor_pointer()
                .flex_shrink_0()
                .size(px(spx(s, 22.0)))
                .rounded(px(spx(s, 5.0)))
                .hover(|st| st.bg(palette.bg_control_secondary))
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
                .on_click(move |_, win, cx| {
                    if !was_blind_drag_consumed() {
                        on_toggle_mask(VaultAction::TogglePassphraseMask, win, cx);
                    }
                })
                .child(kit_icon(eye_icon, spx(s, 13.0), palette.text_muted)),
        )
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(spx(s, 4.0)))
                .py(px(spx(s, 2.0)))
                .px(px(spx(s, 6.0)))
                .bg(palette.bg_keycap)
                .text_size(px(spx(s, 9.5)))
                .line_height(px(spx(s, 13.5)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child("↵"),
        );

    let unlock_island = div()
        .w_full()
        .max_w(px(spx(s, 300.0)))
        .rounded(px(spx(s, LayoutSpec::MODAL_RADIUS)))
        .bg(palette.bg_surface)
        .pt(px(spx(s, 24.0)))
        .px(px(spx(s, 20.0)))
        .pb(px(spx(s, 22.0)))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(spx(s, 14.0)))
        .child(
            div()
                .size(px(spx(s, 48.0)))
                .rounded(px(spx(s, LayoutSpec::MODAL_RADIUS)))
                .bg(palette.accent_blue_soft)
                .flex()
                .items_center()
                .justify_center()
                .child(app_icon(AppIcon::Lock, spx(s, 22.0), palette.accent_blue)),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(spx(s, 4.0)))
                .child(
                    div()
                        .text_size(px(spx(s, 15.0)))
                        .line_height(px(spx(s, 20.0)))
                        .font_weight(ui_weight_bold())
                        .text_color(palette.text_primary)
                        .text_center()
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(spx(s, 10.5)))
                        .line_height(px(spx(s, 15.0)))
                        .text_color(palette.text_muted)
                        .text_center()
                        .child(hint),
                ),
        )
        .child(passphrase_box)
        .when_some(state.unlock_error.clone(), |el, err| {
            el.child(
                div()
                    .w_full()
                    .text_size(px(spx(s, 10.0)))
                    .line_height(px(spx(s, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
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
                .h(px(spx(s, 34.0)))
                .px(px(spx(s, 16.0)))
                .rounded(px(spx(s, 8.0)))
                .bg(palette.accent_blue)
                .hover(|st| st.opacity(0.92))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(spx(s, 11.5)))
                .line_height(px(spx(s, 15.5)))
                .font_weight(ui_weight_bold())
                .text_color(palette.accent_on_primary)
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
                .on_click(move |_, window, cx| {
                    if !was_blind_drag_consumed() {
                        on_unlock(VaultAction::UnlockPassphrase, window, cx);
                    }
                })
                .child(btn_label),
        )
        .when(show_trusted_shortcut, |el| {
            el.child(
                div()
                    .id("btn-vault-trusted-init")
                    .cursor_pointer()
                    .rounded(px(spx(s, 6.0)))
                    .py(px(spx(s, 2.0)))
                    .px(px(spx(s, 6.0)))
                    .hover(|st| st.bg(palette.accent_blue_soft))
                    .text_size(px(spx(s, 10.0)))
                    .line_height(px(spx(s, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_blue)
                    .text_center()
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(move |_, window, cx| {
                        if !was_blind_drag_consumed() {
                            on_trusted(VaultAction::UnlockTrusted, window, cx);
                        }
                    })
                    .child(crate::t!("vault.trusted_unlock_btn").into_owned()),
            )
        })
        .when(
            !props.supports_trusted_keyring && !state.unlock_key_mismatch,
            |el| {
                el.child(
                    div()
                        .text_size(px(spx(s, 9.5)))
                        .line_height(px(spx(s, 13.0)))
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
                    .rounded(px(spx(s, 7.0)))
                    .py(px(spx(s, 4.0)))
                    .px(px(spx(s, 10.0)))
                    .bg(palette.accent_red_soft)
                    .hover(|st| st.opacity(0.88))
                    .text_size(px(spx(s, 10.0)))
                    .line_height(px(spx(s, 14.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_red)
                    .text_center()
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(move |_, window, cx| {
                        if !was_blind_drag_consumed() {
                            on_reset(VaultAction::ResetVault, window, cx);
                        }
                    })
                    .child(crate::t!("vault.reset_vault_btn").into_owned()),
            )
        });

    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_between()
        .gap(px(spx(s, 10.0)))
        .child(top_status_row)
        .child(unlock_island)
        .child(
            div()
                .flex_shrink_0()
                .text_size(px(spx(s, 9.5)))
                .line_height(px(spx(s, 13.0)))
                .text_color(palette.text_muted)
                .text_center()
                .child(footer_security_note),
        )
        .into_any_element()
}
