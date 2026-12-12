//! Account Vault preferences page covering live `vault.db` lock status, inline master
//! passphrase rotation, system keychain / idle-timeout / session unlock policy, and
//! post-autofill clipboard restoration.

use std::rc::Rc;

use cbx_model::{AppConfig, CapabilityState, LayoutSpec, Locale, VaultUnlockPolicy};
use cbx_ui_primitives::{AppIcon, ThemePalette, app_icon};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, Window, div, px};

use crate::focus_driver::focus_text_input;
use crate::platform_bridge::ui_weight_bold;
use crate::runtime::UiEvent;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, bento_horizontal_card, bento_subcard,
    bento_switch_card, bi, card_action_btn, recessed_input_slot, sec_head, segmented_track_bar,
    spx,
};

const VAULT_TIMEOUT_OPTIONS: &[u32] = &[5, 10, 15, 30, 60];

impl SettingsView {
    pub(super) fn submit_vault_passphrase_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let old_pass =
            zeroize::Zeroizing::new(self.vault_old_pass_input.read(cx).value().to_string());
        let new_pass =
            zeroize::Zeroizing::new(self.vault_new_pass_input.read(cx).value().to_string());
        if new_pass.len() < 4 {
            self.vault_pass_status =
                Some((crate::t!("vault.passphrase_too_short").into_owned(), false));
            cx.notify();
            return;
        }

        let snap = self.runtime.render_snapshot();
        let res = if snap.vault_has_passphrase {
            self.runtime
                .engine
                .change_vault_passphrase(old_pass.as_bytes(), new_pass.as_bytes())
        } else {
            let cfg = self.runtime.snapshot_config();
            let cache_trusted = self.cached_capabilities.secret_store_state().is_supported()
                && cfg.vault_unlock_policy == VaultUnlockPolicy::TrustedDeviceNoPrompt;
            if snap.vault_unlocked {
                self.runtime
                    .engine
                    .attach_vault_passphrase_while_unlocked(new_pass.as_bytes())
            } else {
                self.runtime
                    .engine
                    .init_vault_with_passphrase(new_pass.as_bytes(), cache_trusted)
            }
        };

        match res {
            Ok(()) => {
                self.runtime.sync_daemon_vault_dek_after_unlock();
                self.vault_old_pass_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.vault_new_pass_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.vault_pass_changing = false;
                let msg = crate::t!("settings.vault_privacy.pass_updated").into_owned();
                self.vault_pass_status = Some((msg.clone(), true));
                self.focus_self(window, cx);
                self.show_feedback_toast(msg, false, cx);
            }
            Err(_) => {
                let msg = crate::t!("vault.wrong_passphrase").into_owned();
                self.vault_pass_status = Some((msg.clone(), false));
                self.show_feedback_toast(msg, true, cx);
            }
        }
        cx.notify();
    }

    /// Renders the Account Vault settings page.
    pub(super) fn render_account_vault(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let snap = self.runtime.render_snapshot();
        let unlocked = snap.vault_unlocked;
        let has_envelope = snap.vault_has_passphrase;
        let entry_count = snap.vault_rows.len();

        let (tile_bg, tile_fg) = if unlocked {
            (palette.accent_green_soft, palette.accent_green)
        } else {
            (palette.accent_amber_soft, palette.accent_amber_ink)
        };
        let status_headline = if unlocked {
            format!(
                "vault.db {} · {}",
                crate::t!("vault.status_unlocked"),
                crate::t!("vault.count_entries", count = entry_count)
            )
        } else {
            crate::t!("vault.status_locked_pill").into_owned()
        };
        let status_sub = bi(
            cfg.locale,
            "独立 ChaCha20 信封加密 · 密钥内存经 Zeroizing 自动擦除",
            "Independent ChaCha20 envelope encryption · Zeroizing memory wipe",
        );

        let pw_btn_label = if has_envelope {
            crate::t!("settings.vault_privacy.change_pass").into_owned()
        } else {
            crate::t!("settings.vault_privacy.set_pass").into_owned()
        };

        let rt_lock = Rc::clone(&self.runtime);
        let status_card = div()
            .w_full()
            .min_h(px(spx(s, 54.0)))
            .rounded(px(spx(s, LayoutSpec::SETTINGS_CARD_RADIUS)))
            .bg(palette.bg_subcard)
            .py(px(spx(s, 12.0)))
            .px(px(spx(s, 13.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 10.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 9.0)))
                    .child(
                        div()
                            .size(px(spx(s, 30.0)))
                            .rounded(px(spx(s, 8.0)))
                            .bg(tile_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(app_icon(AppIcon::Lock, spx(s, 15.0), tile_fg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(spx(s, 2.0)))
                            .child(
                                div()
                                    .text_size(px(spx(s, 11.0)))
                                    .line_height(px(spx(s, 14.0)))
                                    .font_weight(bold)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(status_headline),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(s, 9.0)))
                                    .line_height(px(spx(s, 12.0)))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(status_sub),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .child(card_action_btn(
                        "settings-vault-change-pw-toggle",
                        &pw_btn_label,
                        24.0,
                        9.0,
                        9.5,
                        palette.bg_control_secondary,
                        palette.text_secondary,
                        FontWeight::MEDIUM,
                        false,
                        false,
                        s,
                        cx.listener(move |this, _, window, cx| {
                            this.vault_pass_changing = !this.vault_pass_changing;
                            this.vault_pass_status = None;
                            if this.vault_pass_changing {
                                let target = if has_envelope {
                                    &this.vault_old_pass_input
                                } else {
                                    &this.vault_new_pass_input
                                };
                                focus_text_input(target, None, window, cx);
                            }
                            cx.notify();
                        }),
                    ))
                    .child(card_action_btn(
                        "settings-vault-lock-now",
                        &crate::t!("settings.vault_privacy.lock_now"),
                        24.0,
                        9.0,
                        9.5,
                        palette.accent_amber_soft,
                        palette.accent_amber_ink,
                        bold,
                        !unlocked,
                        false,
                        s,
                        cx.listener({
                            let locale = cfg.locale;
                            move |this, _, _, cx| {
                                let _ = rt_lock.engine.lock_vault();
                                rt_lock.notify_daemon_vault_locked();
                                rt_lock.notify_ui(UiEvent::HistoryUpdated);
                                let msg = bi(
                                    locale,
                                    "账号保险箱已立即锁定并擦除内存密钥",
                                    "Account vault locked and memory keys wiped",
                                )
                                .to_owned();
                                this.show_feedback_toast(msg, false, cx);
                            }
                        }),
                    )),
            )
            .into_any_element();

        let secret_store_state = self.cached_capabilities.secret_store_state();
        let supports_trusted = secret_store_state.is_supported();
        let policy_sub = match secret_store_state {
            CapabilityState::Supported => bi(
                cfg.locale,
                "DEK 托管系统密钥环，或按空闲超时自动上锁验证主口令",
                "System keychain DEK or idle timeout passphrase verification",
            )
            .to_owned(),
            CapabilityState::Degraded { reason } => {
                crate::i18n::translate(reason.locale_key()).into_owned()
            }
            CapabilityState::Unsupported { reason } => {
                crate::i18n::translate(reason.locale_key()).into_owned()
            }
        };

        let timeout_seg_label = match cfg.locale {
            Locale::ZhCn => format!("超时 {} 分", cfg.vault_timeout_minutes),
            Locale::EnUs => format!("{}m Timeout", cfg.vault_timeout_minutes),
        };
        let rt_pol_1 = Rc::clone(&self.runtime);
        let rt_pol_2 = Rc::clone(&self.runtime);
        let rt_pol_3 = Rc::clone(&self.runtime);
        let pol_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let pol_items: Vec<(String, bool, SegmentClickHandler)> = vec![
            (
                bi(cfg.locale, "免密本机", "Trusted").to_owned(),
                supports_trusted
                    && cfg.vault_unlock_policy == VaultUnlockPolicy::TrustedDeviceNoPrompt,
                Rc::new(cx.listener(move |_, _, _, cx| {
                    if !supports_trusted {
                        return;
                    }
                    let cur_snap = rt_pol_1.render_snapshot();
                    if cur_snap.vault_unlocked {
                        let _ = rt_pol_1.engine.enable_vault_trusted_while_unlocked();
                    } else if cur_snap.vault_exists
                        && rt_pol_1.engine.try_unlock_vault_trusted().unwrap_or(false)
                    {
                        rt_pol_1.sync_daemon_vault_dek_after_unlock();
                    }
                    rt_pol_1.update_config(|c| {
                        c.vault_unlock_policy = VaultUnlockPolicy::TrustedDeviceNoPrompt;
                    });
                    cx.notify();
                })),
            ),
            (
                timeout_seg_label,
                cfg.vault_unlock_policy == VaultUnlockPolicy::PromptWithTimeout,
                Rc::new(cx.listener(move |_, _, _, cx| {
                    let _ = rt_pol_2.engine.clear_vault_trusted_cache();
                    rt_pol_2.update_config(|c| {
                        c.vault_unlock_policy = VaultUnlockPolicy::PromptWithTimeout;
                    });
                    cx.notify();
                })),
            ),
            (
                bi(cfg.locale, "单次会话", "Session").to_owned(),
                cfg.vault_unlock_policy == VaultUnlockPolicy::OncePerSession,
                Rc::new(cx.listener(move |_, _, _, cx| {
                    let _ = rt_pol_3.engine.clear_vault_trusted_cache();
                    rt_pol_3.update_config(|c| {
                        c.vault_unlock_policy = VaultUnlockPolicy::OncePerSession;
                    });
                    cx.notify();
                })),
            ),
        ];

        let unlock_policy_card = bento_horizontal_card(
            bi(cfg.locale, "解锁方式策略", "Unlock Strategy"),
            None,
            Some(&policy_sub),
            segmented_track_bar("vault-policy-seg", pol_spec, bold, pol_items, palette),
            11.0,
            13.0,
            12.0,
            s,
            bold,
            palette,
        );

        let rt_restore = Rc::clone(&self.runtime);
        let restore_card = bento_switch_card(
            "toggle-restore-after-fill",
            &crate::t!("settings.vault_privacy.restore_clipboard"),
            &crate::t!("settings.vault_privacy.restore_clipboard_sub"),
            cfg.restore_clipboard_after_autofill,
            false,
            s,
            bold,
            palette,
            cx.listener(move |_, _, _, cx| {
                rt_restore.update_config(|c| {
                    c.restore_clipboard_after_autofill = !c.restore_clipboard_after_autofill;
                });
                cx.notify();
            }),
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 10.0)))
            .child(status_card)
            .when(self.vault_pass_changing, |el| {
                el.child(self.render_passphrase_form(has_envelope, s, bold, palette, cx))
            })
            .when_some(self.vault_pass_status.clone(), |el, (msg, ok)| {
                let (bg, fg) = if ok {
                    (palette.accent_green_soft, palette.accent_green_ink)
                } else {
                    (palette.accent_red_soft, palette.accent_red)
                };
                el.child(
                    div()
                        .w_full()
                        .rounded(px(spx(s, 8.0)))
                        .bg(bg)
                        .py(px(spx(s, 6.0)))
                        .px(px(spx(s, 10.0)))
                        .text_size(px(spx(s, 9.2)))
                        .line_height(px(spx(s, 12.5)))
                        .text_color(fg)
                        .child(msg),
                )
            })
            .child(sec_head(
                bi(cfg.locale, "解锁与超时策略", "Unlock & Timeout Policy"),
                None,
                s,
                bold,
                palette,
            ))
            .child(unlock_policy_card)
            .when(
                cfg.vault_unlock_policy == VaultUnlockPolicy::PromptWithTimeout,
                |el| {
                    let rt_timeout = Rc::clone(&self.runtime);
                    let mins_items: Vec<(String, bool, SegmentClickHandler)> =
                        VAULT_TIMEOUT_OPTIONS
                            .iter()
                            .copied()
                            .map(|mins| {
                                let rt = Rc::clone(&rt_timeout);
                                let lbl = match cfg.locale {
                                    Locale::ZhCn => format!("{mins} 分钟"),
                                    Locale::EnUs => format!("{mins} min"),
                                };
                                (
                                    lbl,
                                    cfg.vault_timeout_minutes == mins,
                                    Rc::new(cx.listener(move |_, _, _, cx| {
                                        rt.update_config(|c| c.vault_timeout_minutes = mins);
                                        cx.notify();
                                    })) as SegmentClickHandler,
                                )
                            })
                            .collect();
                    el.child(
                        bento_subcard(6.0, 10.0, 0.0, LayoutSpec::SETTINGS_CARD_RADIUS, s, palette)
                            .child(segmented_track_bar(
                                "vault-timeout-mins-seg",
                                SegmentedTrackSpec::settings_full_width(s),
                                bold,
                                mins_items,
                                palette,
                            )),
                    )
                },
            )
            .child(sec_head(
                bi(
                    cfg.locale,
                    "敏感连填与内存防护",
                    "Autofill & Clipboard Hygiene",
                ),
                None,
                s,
                bold,
                palette,
            ))
            .child(restore_card)
            .into_any_element()
    }

    fn render_passphrase_form(
        &self,
        has_envelope: bool,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        bento_subcard(
            10.0,
            12.0,
            7.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            ui_scale,
            palette,
        )
        .when(has_envelope, |card| {
            card.child(recessed_input_slot(
                "vault-old-pass-shield",
                &self.vault_old_pass_input,
                28.0,
                10.0,
                false,
                None,
                ui_scale,
                palette,
            ))
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 6.0)))
                .child(div().flex_1().min_w_0().child(recessed_input_slot(
                    "vault-new-pass-shield",
                    &self.vault_new_pass_input,
                    28.0,
                    10.0,
                    false,
                    None,
                    ui_scale,
                    palette,
                )))
                .child(card_action_btn(
                    "vault-save-pass-btn",
                    &crate::t!("preview.alias_save"),
                    28.0,
                    12.0,
                    10.0,
                    palette.accent_blue,
                    palette.accent_on_primary,
                    bold_weight,
                    false,
                    false,
                    ui_scale,
                    cx.listener(|this, _, win, cx| {
                        this.submit_vault_passphrase_change(win, cx);
                    }),
                )),
        )
        .into_any_element()
    }
}
