//! Account vault security policy, master passphrase management, screen-capture protection,
//! OTP auto-expiration, bounded ignore-regex rules, and application blacklist settings.

use std::rc::Rc;

use cbx_model::{AppConfig, CapabilityState, VaultUnlockPolicy};
use cbx_ui_primitives::{ThemePalette, was_blind_drag_consumed};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, PathPromptOptions, SharedString, Window, div, px};

use crate::focus_driver::focus_text_input;
use crate::runtime::UiEvent;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, clean_segment_bar, clean_toggle_row, clean_toggle_row_stateful,
    header_action_link, inline_add_box, passphrase_input_box, policy_option_card, removable_chip,
    section_header, soft_group,
};

const MAX_IGNORE_REGEX_PATTERN_BYTES: usize = 512;

/// Validation error returned when adding a custom ignore regular-expression rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum IgnoreRegexValidationError {
    Empty,
    TooLong,
    Duplicate,
    InvalidSyntax(String),
}

const VAULT_TIMEOUT_OPTIONS: &[u32] = &[5, 15, 30, 60];
const OTP_EXPIRE_OPTIONS: &[(u32, &str)] = &[
    (0, "settings.vault_privacy.otp_expire_off"),
    (60, "settings.vault_privacy.otp_expire_60s"),
    (180, "settings.vault_privacy.otp_expire_180s"),
    (300, "settings.vault_privacy.otp_expire_300s"),
];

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
                self.vault_old_pass_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.vault_new_pass_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.vault_pass_changing = false;
                self.vault_pass_status = Some((
                    crate::t!("settings.vault_privacy.pass_updated").into_owned(),
                    true,
                ));
                self.focus_self(window, cx);
            }
            Err(_) => {
                self.vault_pass_status =
                    Some((crate::t!("vault.wrong_passphrase").into_owned(), false));
            }
        }
        cx.notify();
    }

    pub(super) fn submit_ignore_regex_rule(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = self.ignore_regex_input.read(cx).value().to_string();
        let mut candidate_list = self.runtime.snapshot_config().ignore_regex_rules;
        match validate_and_push_ignore_regex(&mut candidate_list, &raw) {
            Ok(added) => {
                self.runtime.update_config(|cfg| {
                    let _ = validate_and_push_ignore_regex(&mut cfg.ignore_regex_rules, &added);
                });
                self.ignore_regex_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.ignore_regex_error = None;
                self.ignore_regex_adding = false;
            }
            Err(err) => {
                self.ignore_regex_error = Some(format_ignore_regex_error(&err));
            }
        }
        cx.notify();
    }

    pub(super) fn open_blacklist_app_picker(&mut self, cx: &mut Context<'_, Self>) {
        let modal_guard = self.runtime.enter_modal_dialog();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                crate::t!("settings.vault_privacy.blacklist_browse_prompt").into_owned(),
            )),
        });
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                let name = stem.trim().to_owned();
                if !name.is_empty() {
                    let _ = this.update(cx, |view, cx| {
                        view.runtime.update_config(|cfg| {
                            push_unique_blacklist_app(&mut cfg.app_blacklist, name.clone());
                        });
                        view.blacklist_adding = false;
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    /// Renders Account Vault and Privacy Protection settings.
    pub(super) fn render_vault_privacy(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_pol_1 = Rc::clone(&self.runtime);
        let rt_pol_2 = Rc::clone(&self.runtime);
        let rt_pol_3 = Rc::clone(&self.runtime);
        let rt_timeout = Rc::clone(&self.runtime);
        let rt_lock = Rc::clone(&self.runtime);
        let rt_otp = Rc::clone(&self.runtime);
        let secret_store_state = self.cached_capabilities.secret_store_state();
        let supports_trusted = secret_store_state.is_supported();
        let trusted_unavailable_hint = match secret_store_state {
            CapabilityState::Supported => None,
            CapabilityState::Degraded { reason } => {
                Some(crate::i18n::translate(reason.locale_key()).into_owned())
            }
            CapabilityState::Unsupported { reason } => {
                Some(crate::i18n::translate(reason.locale_key()).into_owned())
            }
        };
        let snap = self.runtime.render_snapshot();
        let _ = snap.vault_exists;
        let has_envelope = snap.vault_has_passphrase;
        let pw_btn_label = if has_envelope {
            crate::t!("settings.vault_privacy.change_pass").into_owned()
        } else {
            crate::t!("settings.vault_privacy.set_pass").into_owned()
        };

        let policy_actions = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(header_action_link(
                "settings-vault-change-pw-toggle",
                pw_btn_label,
                palette.accent_blue,
                None,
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
            .child(header_action_link(
                "settings-vault-lock-now",
                crate::t!("settings.vault_privacy.lock_now").into_owned(),
                palette.text_secondary,
                Some(palette.text_primary),
                cx.listener(move |_, _, _, cx| {
                    let _ = rt_lock.engine.lock_vault();
                    rt_lock.notify_ui(UiEvent::HistoryUpdated);
                    cx.notify();
                }),
            ))
            .into_any_element();

        let trusted_sub = if supports_trusted {
            crate::t!("settings.vault_privacy.policy_trusted_sub")
        } else {
            crate::t!("settings.vault_privacy.policy_trusted_unavailable_sub")
        };

        div()
            .flex()
            .flex_col()
            .gap(px(11.0))
            .child(section_header(
                &crate::t!("settings.vault_privacy.unlock_policy"),
                Some(policy_actions),
                palette,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .child(policy_option_card(
                        "pol-trusted",
                        &crate::t!("settings.vault_privacy.policy_trusted"),
                        &trusted_sub,
                        supports_trusted
                            && cfg.vault_unlock_policy == VaultUnlockPolicy::TrustedDeviceNoPrompt,
                        !supports_trusted,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            if !supports_trusted {
                                return;
                            }
                            let cur_snap = rt_pol_1.render_snapshot();
                            if cur_snap.vault_unlocked {
                                let _ = rt_pol_1.engine.enable_vault_trusted_while_unlocked();
                            } else if cur_snap.vault_exists {
                                let _ = rt_pol_1.engine.try_unlock_vault_trusted();
                            }
                            rt_pol_1.update_config(|c| {
                                c.vault_unlock_policy = VaultUnlockPolicy::TrustedDeviceNoPrompt
                            });
                            cx.notify();
                        }),
                    ))
                    .child(policy_option_card(
                        "pol-timeout",
                        &format!("{} 分钟锁定", cfg.vault_timeout_minutes),
                        "按需主密码解锁",
                        cfg.vault_unlock_policy == VaultUnlockPolicy::PromptWithTimeout,
                        false,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            let _ = rt_pol_2.engine.clear_vault_trusted_cache();
                            rt_pol_2.update_config(|c| {
                                c.vault_unlock_policy = VaultUnlockPolicy::PromptWithTimeout
                            });
                            cx.notify();
                        }),
                    ))
                    .child(policy_option_card(
                        "pol-session",
                        "单次会话",
                        "每次开机仅输一次",
                        cfg.vault_unlock_policy == VaultUnlockPolicy::OncePerSession,
                        false,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            let _ = rt_pol_3.engine.clear_vault_trusted_cache();
                            rt_pol_3.update_config(|c| {
                                c.vault_unlock_policy = VaultUnlockPolicy::OncePerSession
                            });
                            cx.notify();
                        }),
                    )),
            )
            .when_some(trusted_unavailable_hint, |el, hint| {
                el.child(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.5))
                        .text_color(palette.text_muted)
                        .child(hint),
                )
            })
            .when(
                cfg.vault_unlock_policy == VaultUnlockPolicy::PromptWithTimeout,
                |el| {
                    let items = VAULT_TIMEOUT_OPTIONS
                        .iter()
                        .copied()
                        .map(|mins| {
                            let rt = Rc::clone(&rt_timeout);
                            (
                                format!("{mins} 分钟"),
                                cfg.vault_timeout_minutes == mins,
                                Rc::new(cx.listener(move |_, _, _, cx| {
                                    rt.update_config(|c| c.vault_timeout_minutes = mins);
                                    cx.notify();
                                })) as SegmentClickHandler,
                            )
                        })
                        .collect();
                    el.child(clean_segment_bar(palette.bg_code, items, palette))
                },
            )
            .when(self.vault_pass_changing, |el| {
                el.child(self.render_passphrase_form(has_envelope, palette, cx))
            })
            .when_some(self.vault_pass_status.clone(), |el, (msg, ok)| {
                let status_fg = if ok {
                    palette.accent_green
                } else {
                    palette.accent_red
                };
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(status_fg)
                        .child(msg),
                )
            })
            .child(self.render_privacy_toggles_group(cfg, palette, cx))
            .child(section_header(
                &crate::t!("settings.vault_privacy.otp_expire_title"),
                Some(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
                        .child(crate::t!("settings.vault_privacy.otp_expire_sub").into_owned())
                        .into_any_element(),
                ),
                palette,
            ))
            .child(clean_segment_bar(
                palette.bg_code,
                OTP_EXPIRE_OPTIONS
                    .iter()
                    .map(|&(secs, key)| {
                        let rt = Rc::clone(&rt_otp);
                        (
                            crate::t!(key).into_owned(),
                            cfg.auto_expire_otp_seconds == secs,
                            Rc::new(cx.listener(move |_, _, _, cx| {
                                rt.update_config(|c| c.auto_expire_otp_seconds = secs);
                                cx.notify();
                            })) as SegmentClickHandler,
                        )
                    })
                    .collect(),
                palette,
            ))
            .child(self.render_ignore_regex_header(palette, cx))
            .child(self.render_ignore_regex_group(cfg, palette, cx))
            .child(self.render_blacklist_header(palette, cx))
            .child(self.render_blacklist_group(cfg, palette, cx))
            .into_any_element()
    }

    fn render_privacy_toggles_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_capture = Rc::clone(&self.runtime);
        let rt_conf = Rc::clone(&self.runtime);
        let rt_secrets = Rc::clone(&self.runtime);
        let rt_private = Rc::clone(&self.runtime);
        let rt_rest = Rc::clone(&self.runtime);
        let rt_mask = Rc::clone(&self.runtime);
        let capture_state = self.cached_capabilities.capture_protection_state();
        let supports_capture_protection = capture_state.is_supported();
        let capture_sub = match capture_state {
            CapabilityState::Supported => {
                crate::t!("settings.vault_privacy.hide_screen_capture_sub")
            }
            CapabilityState::Degraded { reason } => crate::i18n::translate(reason.locale_key()),
            CapabilityState::Unsupported { reason } => crate::i18n::translate(reason.locale_key()),
        };

        soft_group(10.0, 14.0, 10.0, palette)
            .child(clean_toggle_row_stateful(
                "toggle-hide-screen-capture",
                &crate::t!("settings.vault_privacy.hide_screen_capture"),
                &capture_sub,
                supports_capture_protection && cfg.hide_from_screen_capture,
                !supports_capture_protection,
                palette,
                cx.listener(move |_, _, _, cx| {
                    if !supports_capture_protection {
                        return;
                    }
                    let updated = rt_capture.update_config(|c| {
                        c.hide_from_screen_capture = !c.hide_from_screen_capture;
                    });
                    let _ = rt_capture
                        .platform
                        .window_frame
                        .set_main_window_capture_protection(updated.hide_from_screen_capture);
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-ignore-confidential",
                &crate::t!("settings.vault_privacy.ignore_confidential"),
                &crate::t!("settings.vault_privacy.ignore_confidential_sub"),
                cfg.ignore_confidential_clipboard,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_conf.update_config(|c| {
                        c.ignore_confidential_clipboard = !c.ignore_confidential_clipboard
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-filter-sensitive-secrets",
                &crate::t!("settings.vault_privacy.filter_sensitive_secrets"),
                &crate::t!("settings.vault_privacy.filter_sensitive_secrets_sub"),
                cfg.filter_sensitive_secrets,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_secrets.update_config(|c| {
                        c.filter_sensitive_secrets = !c.filter_sensitive_secrets;
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-ignore-private-browsing",
                &crate::t!("settings.vault_privacy.ignore_private_browsing"),
                &crate::t!("settings.vault_privacy.ignore_private_browsing_sub"),
                cfg.ignore_private_browsing,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_private.update_config(|c| {
                        c.ignore_private_browsing = !c.ignore_private_browsing;
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-restore-after-fill",
                &crate::t!("settings.vault_privacy.restore_clipboard"),
                &crate::t!("settings.vault_privacy.restore_clipboard_sub"),
                cfg.restore_clipboard_after_autofill,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_rest.update_config(|c| {
                        c.restore_clipboard_after_autofill = !c.restore_clipboard_after_autofill
                    });
                    cx.notify();
                }),
            ))
            .child(clean_toggle_row(
                "toggle-mask-sensitive-preview",
                &crate::t!("settings.vault_privacy.mask_sensitive"),
                &crate::t!("settings.vault_privacy.mask_sensitive_sub"),
                cfg.mask_sensitive_preview,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_mask.update_config(|c| {
                        c.mask_sensitive_preview = !c.mask_sensitive_preview;
                    });
                    rt_mask.notify_ui(UiEvent::HistoryUpdated);
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    fn render_ignore_regex_header(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        section_header(
            &crate::t!("settings.vault_privacy.ignore_regex_title"),
            Some(header_action_link(
                "regex-toggle-add-btn",
                crate::t!("settings.vault_privacy.ignore_regex_add").into_owned(),
                palette.accent_blue,
                None,
                cx.listener(|this, _, window, cx| {
                    this.ignore_regex_adding = !this.ignore_regex_adding;
                    this.ignore_regex_error = None;
                    if this.ignore_regex_adding {
                        focus_text_input(&this.ignore_regex_input, None, window, cx);
                    }
                    cx.notify();
                }),
            )),
            palette,
        )
    }

    fn render_ignore_regex_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(10.0, 12.0, 8.0, palette)
            .when(self.ignore_regex_adding, |el| {
                let submit_btn = div()
                    .id("regex-add-submit-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(24.0))
                    .px(px(9.0))
                    .rounded(px(6.0))
                    .bg(palette.accent_blue)
                    .flex()
                    .items_center()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_on_primary)
                    .on_click(cx.listener(|this, _, win, cx| {
                        if !was_blind_drag_consumed() {
                            this.submit_ignore_regex_rule(win, cx);
                        }
                    }))
                    .child(crate::t!("preview.alias_save").into_owned())
                    .into_any_element();

                el.child(
                    inline_add_box(
                        "regex-input-shield",
                        &self.ignore_regex_input,
                        submit_btn,
                        palette,
                    )
                    .when_some(self.ignore_regex_error.clone(), |d, err| {
                        d.child(
                            div()
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .text_color(palette.accent_red)
                                .child(err),
                        )
                    }),
                )
            })
            .child(div().w_full().flex().flex_wrap().gap(px(6.0)).children(
                cfg.ignore_regex_rules.iter().enumerate().map(|(idx, pat)| {
                    let pat_cmp = pat.clone();
                    let rt_rm = Rc::clone(&self.runtime);
                    removable_chip(
                        SharedString::from(format!("regex-chip-{idx}")),
                        format!("{pat} ×"),
                        true,
                        10.0,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_rm.update_config(|c| {
                                c.ignore_regex_rules.retain(|item| item != &pat_cmp);
                            });
                            cx.notify();
                        }),
                    )
                }),
            ))
            .into_any_element()
    }

    fn render_passphrase_form(
        &self,
        has_envelope: bool,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(10.0, 12.0, 7.0, palette)
            .when(has_envelope, |g| {
                g.child(
                    passphrase_input_box(
                        "vault-old-pass-shield",
                        &self.vault_old_pass_input,
                        palette,
                    )
                    .w_full(),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        passphrase_input_box(
                            "vault-new-pass-shield",
                            &self.vault_new_pass_input,
                            palette,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        div()
                            .id("vault-save-pass-btn")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .h(px(28.0))
                            .px(px(11.0))
                            .rounded(px(6.0))
                            .bg(palette.accent_blue)
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_on_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.submit_vault_passphrase_change(win, cx);
                                }
                            }))
                            .child(crate::t!("preview.alias_save").into_owned()),
                    ),
            )
            .into_any_element()
    }

    fn render_blacklist_header(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_preset = Rc::clone(&self.runtime);
        let actions = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(header_action_link(
                "bl-fill-presets-btn",
                crate::t!("settings.vault_privacy.blacklist_fill_presets").into_owned(),
                palette.text_secondary,
                Some(palette.accent_blue),
                cx.listener(move |_, _, _, cx| {
                    rt_preset.update_config(|cfg| {
                        for app in AppConfig::preset_password_manager_blacklist() {
                            push_unique_blacklist_app(&mut cfg.app_blacklist, app);
                        }
                    });
                    cx.notify();
                }),
            ))
            .child(header_action_link(
                "bl-toggle-add-btn",
                "+ 选择应用".to_owned(),
                palette.accent_blue,
                None,
                cx.listener(|this, _, window, cx| {
                    this.blacklist_adding = !this.blacklist_adding;
                    if this.blacklist_adding {
                        this.running_apps = this
                            .runtime
                            .platform
                            .window_focus
                            .list_running_desktop_apps();
                        focus_text_input(&this.blacklist_input, None, window, cx);
                    }
                    cx.notify();
                }),
            ))
            .into_any_element();

        section_header("忽略应用黑名单", Some(actions), palette)
    }

    fn render_blacklist_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(10.0, 12.0, 8.0, palette)
            .when(self.blacklist_adding, |el| {
                let available_apps = filter_available_apps(&self.running_apps, &cfg.app_blacklist);
                let browse_btn = div()
                    .id("bl-browse-app-btn")
                    .cursor_pointer()
                    .flex_shrink_0()
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(palette.bg_window)
                    .hover(|s| s.bg(palette.bg_hover))
                    .flex()
                    .items_center()
                    .text_size(px(10.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_blue)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.open_blacklist_app_picker(cx);
                        }
                    }))
                    .child(crate::t!("settings.vault_privacy.blacklist_browse_app").into_owned())
                    .into_any_element();

                el.child(
                    inline_add_box(
                        "bl-input-shield",
                        &self.blacklist_input,
                        browse_btn,
                        palette,
                    )
                    .when(!available_apps.is_empty(), |box_el| {
                        box_el.child(
                            div().w_full().flex().flex_wrap().gap(px(5.0)).children(
                                available_apps.into_iter().take(12).enumerate().map(
                                    |(idx, app)| {
                                        let rt_add = Rc::clone(&self.runtime);
                                        let app_add = app.clone();
                                        div()
                                            .id(SharedString::from(format!("bl-pick-{idx}")))
                                            .cursor_pointer()
                                            .px(px(7.0))
                                            .py(px(3.0))
                                            .rounded(px(6.0))
                                            .bg(palette.bg_window)
                                            .hover(|s| s.bg(palette.bg_selected))
                                            .text_size(px(10.0))
                                            .text_color(palette.text_primary)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if was_blind_drag_consumed() {
                                                    return;
                                                }
                                                let name = app_add.clone();
                                                rt_add.update_config(|c| {
                                                    push_unique_blacklist_app(
                                                        &mut c.app_blacklist,
                                                        name,
                                                    );
                                                });
                                                this.blacklist_adding = false;
                                                cx.notify();
                                            }))
                                            .child(format!("+ {app}"))
                                    },
                                ),
                            ),
                        )
                    }),
                )
            })
            .child(div().w_full().flex().flex_wrap().gap(px(6.0)).children(
                cfg.app_blacklist.iter().enumerate().map(|(idx, app)| {
                    let app_cmp = app.clone();
                    let rt_rm = Rc::clone(&self.runtime);
                    removable_chip(
                        SharedString::from(format!("bl-chip-{idx}")),
                        format!("{app} ×"),
                        false,
                        10.5,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_rm.update_config(|c| {
                                c.app_blacklist.retain(|item| item != &app_cmp);
                            });
                            cx.notify();
                        }),
                    )
                }),
            ))
            .into_any_element()
    }
}

/// Validates a candidate ignore regular expression against safety bounds and syntax rules,
/// appending it to `rules` on success.
pub(crate) fn validate_and_push_ignore_regex(
    rules: &mut Vec<String>,
    raw: &str,
) -> Result<String, IgnoreRegexValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(IgnoreRegexValidationError::Empty);
    }
    if trimmed.len() > MAX_IGNORE_REGEX_PATTERN_BYTES {
        return Err(IgnoreRegexValidationError::TooLong);
    }
    if rules.iter().any(|existing| existing == trimmed) {
        return Err(IgnoreRegexValidationError::Duplicate);
    }
    cbx_engine::validate_ignore_regex(trimmed)
        .map_err(IgnoreRegexValidationError::InvalidSyntax)?;
    let owned = trimmed.to_owned();
    rules.push(owned.clone());
    Ok(owned)
}

fn format_ignore_regex_error(err: &IgnoreRegexValidationError) -> String {
    match err {
        IgnoreRegexValidationError::Empty => {
            crate::t!("settings.vault_privacy.ignore_regex_empty").into_owned()
        }
        IgnoreRegexValidationError::TooLong => {
            crate::t!("settings.vault_privacy.ignore_regex_too_long").into_owned()
        }
        IgnoreRegexValidationError::Duplicate => {
            crate::t!("settings.vault_privacy.ignore_regex_duplicate").into_owned()
        }
        IgnoreRegexValidationError::InvalidSyntax(reason) => crate::t!(
            "settings.vault_privacy.ignore_regex_invalid",
            error = reason
        )
        .into_owned(),
    }
}

pub(super) fn push_unique_blacklist_app(blacklist: &mut Vec<String>, candidate: String) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty()
        || blacklist
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
    {
        return false;
    }
    blacklist.push(trimmed.to_owned());
    true
}

fn filter_available_apps(running: &[String], blacklist: &[String]) -> Vec<String> {
    running
        .iter()
        .filter(|app| !blacklist.iter().any(|b| b.eq_ignore_ascii_case(app)))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blacklist_helpers_deduplicate_case_insensitively() {
        let mut list = vec!["1Password".to_owned()];
        assert!(!push_unique_blacklist_app(
            &mut list,
            "1password".to_owned()
        ));
        assert!(!push_unique_blacklist_app(&mut list, "   ".to_owned()));
        assert!(push_unique_blacklist_app(
            &mut list,
            " KeePassXC ".to_owned()
        ));
        assert_eq!(list, vec!["1Password", "KeePassXC"]);

        let running = vec![
            "1password".to_owned(),
            "Bitwarden".to_owned(),
            "keepassxc".to_owned(),
        ];
        assert_eq!(filter_available_apps(&running, &list), vec!["Bitwarden"]);
    }

    #[test]
    fn ignore_regex_validator_accepts_valid_and_rejects_invalid_duplicate_or_oversized() {
        let mut rules = Vec::new();
        assert_eq!(
            validate_and_push_ignore_regex(&mut rules, "   "),
            Err(IgnoreRegexValidationError::Empty)
        );
        assert!(matches!(
            validate_and_push_ignore_regex(&mut rules, "[unclosed("),
            Err(IgnoreRegexValidationError::InvalidSyntax(_))
        ));
        let huge = "a".repeat(MAX_IGNORE_REGEX_PATTERN_BYTES + 1);
        assert_eq!(
            validate_and_push_ignore_regex(&mut rules, &huge),
            Err(IgnoreRegexValidationError::TooLong)
        );
        assert_eq!(
            validate_and_push_ignore_regex(&mut rules, "  ^SECRET_[0-9]+$  "),
            Ok("^SECRET_[0-9]+$".to_owned())
        );
        assert_eq!(
            validate_and_push_ignore_regex(&mut rules, "^SECRET_[0-9]+$"),
            Err(IgnoreRegexValidationError::Duplicate)
        );
        assert_eq!(rules, vec!["^SECRET_[0-9]+$".to_owned()]);
    }
}
