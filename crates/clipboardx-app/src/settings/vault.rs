use std::rc::Rc;

use clipboardx_model::{AppConfig, VaultUnlockPolicy};
use clipboardx_platform::{list_running_desktop_apps, set_own_window_capture_protection};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Focusable, FontWeight, PathPromptOptions, SharedString, Window, div,
    px,
};
use regex::RegexBuilder;
use rust_i18n::t;

use crate::icons::{input_shield, was_blind_drag_consumed};
use crate::theme::{ThemePalette, mono_font_family, ui_weight_bold};

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, clean_segment_bar, clean_toggle_row, clean_toggle_row_stateful,
    section_header, soft_group,
};

const MAX_IGNORE_REGEX_PATTERN_BYTES: usize = 512;
const MAX_IGNORE_REGEX_SIZE_LIMIT: usize = 256 * 1024;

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
            self.vault_pass_status = Some((t!("vault.passphrase_too_short").to_string(), false));
            cx.notify();
            return;
        }

        let has_envelope = self.runtime.vault.has_passphrase_envelope();
        let res = if has_envelope {
            self.runtime
                .vault
                .change_passphrase(old_pass.as_bytes(), new_pass.as_bytes())
        } else {
            let cfg = self.runtime.snapshot_config();
            let cache_trusted = crate::shell::policy::supports_trusted_vault_keyring()
                && cfg.vault_unlock_policy == VaultUnlockPolicy::TrustedDeviceNoPrompt;
            if self
                .runtime
                .vault
                .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
            {
                self.runtime
                    .vault
                    .attach_passphrase_while_unlocked(new_pass.as_bytes())
            } else {
                self.runtime
                    .vault
                    .init_with_passphrase(new_pass.as_bytes(), cache_trusted)
            }
        };

        match res {
            Ok(()) => {
                self.vault_old_pass_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.vault_new_pass_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.vault_pass_changing = false;
                self.vault_pass_status =
                    Some((t!("settings.vault_privacy.pass_updated").to_string(), true));
                self.focus_self(window, cx);
            }
            Err(_) => {
                self.vault_pass_status = Some((t!("vault.wrong_passphrase").to_string(), false));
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
        let existing = self.runtime.snapshot_config().ignore_regex_rules;
        let mut candidate_list = existing;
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
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                t!("settings.vault_privacy.blacklist_browse_prompt").to_string(),
            )),
        });
        cx.spawn(async move |this, cx| {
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
        let rt_conf = Rc::clone(&self.runtime);
        let rt_capture = Rc::clone(&self.runtime);
        let rt_secrets = Rc::clone(&self.runtime);
        let rt_private = Rc::clone(&self.runtime);
        let rt_rest = Rc::clone(&self.runtime);
        let rt_mask = Rc::clone(&self.runtime);
        let rt_otp = Rc::clone(&self.runtime);
        let supports_trusted = crate::shell::policy::supports_trusted_vault_keyring();
        let supports_capture_protection = crate::shell::policy::capture_protection_supported();
        let has_envelope = self.runtime.vault.has_passphrase_envelope();
        let pw_btn_label = if has_envelope {
            t!("settings.vault_privacy.change_pass").to_string()
        } else {
            t!("settings.vault_privacy.set_pass").to_string()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(11.0))
            .child(section_header(
                &t!("settings.vault_privacy.unlock_policy"),
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id("settings-vault-change-pw-toggle")
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent_blue)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !was_blind_drag_consumed() {
                                        this.vault_pass_changing = !this.vault_pass_changing;
                                        this.vault_pass_status = None;
                                        if this.vault_pass_changing {
                                            let fh = if has_envelope {
                                                this.vault_old_pass_input.read(cx).focus_handle(cx)
                                            } else {
                                                this.vault_new_pass_input.read(cx).focus_handle(cx)
                                            };
                                            window.focus(&fh, cx);
                                        }
                                        cx.notify();
                                    }
                                }))
                                .child(pw_btn_label),
                        )
                        .child(
                            div()
                                .id("settings-vault-lock-now")
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_secondary)
                                .hover(|s| s.text_color(palette.text_primary))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        rt_lock.vault.lock();
                                        rt_lock.notify_ui(crate::state::UiEvent::HistoryUpdated);
                                        cx.notify();
                                    }
                                }))
                                .child(t!("settings.vault_privacy.lock_now").to_string()),
                        )
                        .into_any_element(),
                ),
                palette,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .child(policy_option_card(
                        "pol-trusted",
                        &t!("settings.vault_privacy.policy_trusted"),
                        &if supports_trusted {
                            t!("settings.vault_privacy.policy_trusted_sub")
                        } else {
                            t!("settings.vault_privacy.policy_trusted_unavailable_sub")
                        },
                        supports_trusted
                            && cfg.vault_unlock_policy == VaultUnlockPolicy::TrustedDeviceNoPrompt,
                        !supports_trusted,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            if !supports_trusted {
                                return;
                            }
                            if rt_pol_1
                                .vault
                                .is_unlocked(VaultUnlockPolicy::OncePerSession, 60)
                            {
                                let _ = rt_pol_1.vault.enable_trusted_while_unlocked();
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
                            let _ = rt_pol_2.vault.clear_trusted_cache();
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
                            let _ = rt_pol_3.vault.clear_trusted_cache();
                            rt_pol_3.update_config(|c| {
                                c.vault_unlock_policy = VaultUnlockPolicy::OncePerSession
                            });
                            cx.notify();
                        }),
                    )),
            )
            .when(!supports_trusted, |el| {
                el.child(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.5))
                        .text_color(palette.text_muted)
                        .child(
                            t!("settings.vault_privacy.policy_trusted_unavailable_hint")
                                .to_string(),
                        ),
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
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(if ok {
                            palette.accent_green
                        } else {
                            palette.accent_red
                        })
                        .child(msg),
                )
            })
            .child(
                soft_group(10.0, 14.0, 10.0, palette)
                    .child(clean_toggle_row_stateful(
                        "toggle-hide-screen-capture",
                        &t!("settings.vault_privacy.hide_screen_capture"),
                        &if supports_capture_protection {
                            t!("settings.vault_privacy.hide_screen_capture_sub")
                        } else {
                            t!("settings.vault_privacy.hide_screen_capture_unsupported")
                        },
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
                            let _ =
                                set_own_window_capture_protection(updated.hide_from_screen_capture);
                            cx.notify();
                        }),
                    ))
                    .child(clean_toggle_row(
                        "toggle-ignore-confidential",
                        &t!("settings.vault_privacy.ignore_confidential"),
                        &t!("settings.vault_privacy.ignore_confidential_sub"),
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
                        &t!("settings.vault_privacy.filter_sensitive_secrets"),
                        &t!("settings.vault_privacy.filter_sensitive_secrets_sub"),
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
                        &t!("settings.vault_privacy.ignore_private_browsing"),
                        &t!("settings.vault_privacy.ignore_private_browsing_sub"),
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
                        &t!("settings.vault_privacy.restore_clipboard"),
                        &t!("settings.vault_privacy.restore_clipboard_sub"),
                        cfg.restore_clipboard_after_autofill,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_rest.update_config(|c| {
                                c.restore_clipboard_after_autofill =
                                    !c.restore_clipboard_after_autofill
                            });
                            cx.notify();
                        }),
                    ))
                    .child(clean_toggle_row(
                        "toggle-mask-sensitive-preview",
                        &t!("settings.vault_privacy.mask_sensitive"),
                        &t!("settings.vault_privacy.mask_sensitive_sub"),
                        cfg.mask_sensitive_preview,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_mask.update_config(|c| {
                                c.mask_sensitive_preview = !c.mask_sensitive_preview;
                            });
                            rt_mask.notify_ui(crate::state::UiEvent::HistoryUpdated);
                            cx.notify();
                        }),
                    )),
            )
            .child(section_header(
                &t!("settings.vault_privacy.otp_expire_title"),
                Some(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
                        .child(t!("settings.vault_privacy.otp_expire_sub").to_string())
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
                            t!(key).to_string(),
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

    fn render_ignore_regex_header(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        section_header(
            &t!("settings.vault_privacy.ignore_regex_title"),
            Some(
                div()
                    .id("regex-toggle-add-btn")
                    .cursor_pointer()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_blue)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !was_blind_drag_consumed() {
                            this.ignore_regex_adding = !this.ignore_regex_adding;
                            this.ignore_regex_error = None;
                            if this.ignore_regex_adding {
                                let fh = this.ignore_regex_input.read(cx).focus_handle(cx);
                                window.focus(&fh, cx);
                            }
                            cx.notify();
                        }
                    }))
                    .child(t!("settings.vault_privacy.ignore_regex_add").to_string())
                    .into_any_element(),
            ),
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
                el.child(
                    div()
                        .w_full()
                        .rounded(px(8.0))
                        .bg(palette.bg_surface)
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .bg(palette.bg_window)
                                        .px(px(8.0))
                                        .flex()
                                        .items_center()
                                        .child(input_shield(
                                            "regex-input-shield",
                                            Input::new(&self.ignore_regex_input)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .text_size(px(10.0))
                                                .into_any_element(),
                                        )),
                                )
                                .child(
                                    div()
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
                                        .child(t!("preview.alias_save").to_string()),
                                ),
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
                    div()
                        .id(SharedString::from(format!("regex-chip-{idx}")))
                        .cursor_pointer()
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_surface)
                        .hover(|s| s.bg(palette.bg_hover))
                        .font_family(mono_font_family())
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(palette.text_primary)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !was_blind_drag_consumed() {
                                rt_rm.update_config(|c| {
                                    c.ignore_regex_rules.retain(|item| item != &pat_cmp);
                                });
                                cx.notify();
                            }
                        }))
                        .child(format!("{pat} ×"))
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
                    div()
                        .w_full()
                        .h(px(28.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_surface)
                        .px(px(9.0))
                        .flex()
                        .items_center()
                        .child(input_shield(
                            "vault-old-pass-shield",
                            Input::new(&self.vault_old_pass_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(11.0))
                                .into_any_element(),
                        )),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .bg(palette.bg_surface)
                            .px(px(9.0))
                            .flex()
                            .items_center()
                            .child(input_shield(
                                "vault-new-pass-shield",
                                Input::new(&self.vault_new_pass_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .text_size(px(11.0))
                                    .into_any_element(),
                            )),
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
                            .child(t!("preview.alias_save").to_string()),
                    ),
            )
            .into_any_element()
    }

    fn render_blacklist_header(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        section_header(
            "忽略应用黑名单",
            Some(
                div()
                    .id("bl-toggle-add-btn")
                    .cursor_pointer()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_blue)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !was_blind_drag_consumed() {
                            this.blacklist_adding = !this.blacklist_adding;
                            if this.blacklist_adding {
                                this.running_apps = list_running_desktop_apps();
                                let fh = this.blacklist_input.read(cx).focus_handle(cx);
                                window.focus(&fh, cx);
                            }
                            cx.notify();
                        }
                    }))
                    .child("+ 选择应用")
                    .into_any_element(),
            ),
            palette,
        )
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
                el.child(
                    div()
                        .w_full()
                        .rounded(px(8.0))
                        .bg(palette.bg_surface)
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h(px(24.0))
                                        .rounded(px(6.0))
                                        .bg(palette.bg_window)
                                        .px(px(8.0))
                                        .flex()
                                        .items_center()
                                        .child(input_shield(
                                            "bl-input-shield",
                                            Input::new(&self.blacklist_input)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .text_size(px(10.0))
                                                .into_any_element(),
                                        )),
                                )
                                .child(
                                    div()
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
                                        .child(
                                            t!("settings.vault_privacy.blacklist_browse_app")
                                                .to_string(),
                                        ),
                                ),
                        )
                        .when(!available_apps.is_empty(), |el| {
                            el.child(div().w_full().flex().flex_wrap().gap(px(5.0)).children(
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
                            ))
                        }),
                )
            })
            .child(div().w_full().flex().flex_wrap().gap(px(6.0)).children(
                cfg.app_blacklist.iter().enumerate().map(|(idx, app)| {
                    let app_cmp = app.clone();
                    let rt_rm = Rc::clone(&self.runtime);
                    div()
                        .id(SharedString::from(format!("bl-chip-{idx}")))
                        .cursor_pointer()
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_surface)
                        .hover(|s| s.bg(palette.bg_hover))
                        .text_size(px(10.5))
                        .line_height(px(13.0))
                        .text_color(palette.text_primary)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !was_blind_drag_consumed() {
                                rt_rm.update_config(|c| {
                                    c.app_blacklist.retain(|item| item != &app_cmp);
                                });
                                cx.notify();
                            }
                        }))
                        .child(format!("{app} ×"))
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
    RegexBuilder::new(trimmed)
        .size_limit(MAX_IGNORE_REGEX_SIZE_LIMIT)
        .dfa_size_limit(MAX_IGNORE_REGEX_SIZE_LIMIT)
        .build()
        .map_err(|err| IgnoreRegexValidationError::InvalidSyntax(err.to_string()))?;
    let owned = trimmed.to_owned();
    rules.push(owned.clone());
    Ok(owned)
}

fn format_ignore_regex_error(err: &IgnoreRegexValidationError) -> String {
    match err {
        IgnoreRegexValidationError::Empty => {
            t!("settings.vault_privacy.ignore_regex_empty").to_string()
        }
        IgnoreRegexValidationError::TooLong => {
            t!("settings.vault_privacy.ignore_regex_too_long").to_string()
        }
        IgnoreRegexValidationError::Duplicate => {
            t!("settings.vault_privacy.ignore_regex_duplicate").to_string()
        }
        IgnoreRegexValidationError::InvalidSyntax(reason) => t!(
            "settings.vault_privacy.ignore_regex_invalid",
            error = reason
        )
        .to_string(),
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

fn policy_option_card(
    id: &'static str,
    title: &str,
    subtitle: &str,
    active: bool,
    disabled: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .when(!disabled, |el| el.cursor_pointer())
        .flex_1()
        .rounded(px(9.0))
        .bg(if active {
            palette.bg_selected
        } else {
            palette.bg_window
        })
        .when(!disabled && !active, |el| {
            el.hover(|s| s.bg(palette.bg_hover))
        })
        .when(disabled, |el| el.opacity(0.55))
        .px(px(10.0))
        .py(px(9.0))
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(11.0))
                .line_height(px(14.0))
                .font_weight(if active {
                    ui_weight_bold()
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if disabled {
                    palette.text_muted
                } else if active {
                    palette.accent_blue
                } else {
                    palette.text_primary
                })
                .truncate()
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_size(px(9.5))
                .line_height(px(13.0))
                .text_color(palette.text_muted)
                .truncate()
                .child(subtitle.to_owned()),
        )
        .into_any_element()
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
