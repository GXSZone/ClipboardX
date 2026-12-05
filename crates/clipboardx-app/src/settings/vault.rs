use std::rc::Rc;

use clipboardx_model::{AppConfig, Locale, VaultUnlockPolicy};
use clipboardx_platform::{list_running_desktop_apps, set_own_window_capture_protection};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Focusable, FontWeight, MouseButton, PathPromptOptions, SharedString,
    Window, div, px,
};
use rust_i18n::t;

use crate::icons::{input_shield, reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::theme::{GlassTokens, ThemePalette, mono_font_family, ui_weight_bold};

use super::SettingsView;
use super::shared::{
    RadioCardProps, SegmentClickHandler, SlidingSegmentSpec, ToggleRowProps, clean_toggle_row,
    clean_toggle_row_props, divided_card, pill_input_well, primary_cta_pill, radio_card,
    secondary_pill, section_header, sliding_segment_bar, soft_group, uniform_track_slot_widths,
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

pub(super) const VAULT_TIMEOUT_OPTIONS: &[u32] = &[5, 15, 30, 60];
pub(super) const OTP_EXPIRE_OPTIONS: &[(u32, &str)] = &[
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
        _palette: &ThemePalette,
        glass: &GlassTokens,
        content_inner_w: f32,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let full_w4 = uniform_track_slot_widths(content_inner_w, 4, 2.5, 2.0);
        let timeout_idx = VAULT_TIMEOUT_OPTIONS
            .iter()
            .position(|&m| m == cfg.vault_timeout_minutes);
        let otp_idx = OTP_EXPIRE_OPTIONS
            .iter()
            .position(|&(s, _)| s == cfg.auto_expire_otp_seconds);
        let rt_pol_1 = Rc::clone(&self.runtime);
        let rt_pol_2 = Rc::clone(&self.runtime);
        let rt_pol_3 = Rc::clone(&self.runtime);
        let rt_timeout = Rc::clone(&self.runtime);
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

        let trusted_title = t!("settings.vault_privacy.policy_trusted").to_string();
        let trusted_sub = if supports_trusted {
            t!("settings.vault_privacy.policy_trusted_sub").to_string()
        } else {
            t!("settings.vault_privacy.policy_trusted_unavailable_sub").to_string()
        };
        let timeout_title = t!(
            "settings.vault_privacy.policy_timeout",
            mins = cfg.vault_timeout_minutes
        )
        .to_string();
        let timeout_sub = t!("settings.vault_privacy.policy_timeout_sub").to_string();
        let session_title = t!("settings.vault_privacy.policy_session").to_string();
        let session_sub = t!("settings.vault_privacy.policy_session_sub").to_string();

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(section_header(
                &t!("settings.vault_privacy.unlock_policy"),
                Some(
                    div()
                        .id("settings-vault-change-pw-toggle")
                        .cursor_pointer()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.accent_text)
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            reset_blind_drag_click_guard();
                        })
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
                        .child(pw_btn_label)
                        .into_any_element(),
                ),
                glass,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .child(radio_card(
                        RadioCardProps {
                            id: SharedString::from("pol-trusted"),
                            title: &trusted_title,
                            subtitle: &trusted_sub,
                            active: supports_trusted
                                && cfg.vault_unlock_policy
                                    == VaultUnlockPolicy::TrustedDeviceNoPrompt,
                            disabled: !supports_trusted,
                        },
                        glass,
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
                    .child(radio_card(
                        RadioCardProps {
                            id: SharedString::from("pol-timeout"),
                            title: &timeout_title,
                            subtitle: &timeout_sub,
                            active: cfg.vault_unlock_policy == VaultUnlockPolicy::PromptWithTimeout,
                            disabled: false,
                        },
                        glass,
                        cx.listener(move |_, _, _, cx| {
                            let _ = rt_pol_2.vault.clear_trusted_cache();
                            rt_pol_2.update_config(|c| {
                                c.vault_unlock_policy = VaultUnlockPolicy::PromptWithTimeout
                            });
                            cx.notify();
                        }),
                    ))
                    .child(radio_card(
                        RadioCardProps {
                            id: SharedString::from("pol-session"),
                            title: &session_title,
                            subtitle: &session_sub,
                            active: cfg.vault_unlock_policy == VaultUnlockPolicy::OncePerSession,
                            disabled: false,
                        },
                        glass,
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
                        .text_color(glass.text_muted)
                        .child(
                            t!("settings.vault_privacy.policy_trusted_unavailable_hint")
                                .to_string(),
                        ),
                )
            })
            .when(
                cfg.vault_unlock_policy == VaultUnlockPolicy::PromptWithTimeout,
                |el| {
                    let locale = cfg.locale;
                    let items: Vec<(String, SegmentClickHandler)> = VAULT_TIMEOUT_OPTIONS
                        .iter()
                        .copied()
                        .map(|mins| {
                            let rt = Rc::clone(&rt_timeout);
                            (
                                format_timeout_option(mins, locale),
                                Rc::new(cx.listener(move |_, _, _, cx| {
                                    rt.update_config(|c| c.vault_timeout_minutes = mins);
                                    cx.notify();
                                })) as SegmentClickHandler,
                            )
                        })
                        .collect();
                    el.child(sliding_segment_bar(
                        SlidingSegmentSpec {
                            id_prefix: "vault-timeout",
                            slot_widths: &full_w4,
                            track_height: 29.0,
                            pad_x: 2.5,
                            pad_y: 2.0,
                            slot_gap: 2.0,
                            font_px: 10.5,
                            monospace: false,
                            active_index: timeout_idx,
                        },
                        items,
                        &self.vault_timeout_pill_spring,
                        glass,
                    ))
                },
            )
            .when(self.vault_pass_changing, |el| {
                el.child(self.render_passphrase_form(has_envelope, glass, cx))
            })
            .when_some(self.vault_pass_status.clone(), |el, (msg, ok)| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if ok {
                            glass.status_green_text
                        } else {
                            glass.danger_text
                        })
                        .child(msg),
                )
            })
            .child(divided_card(
                vec![
                    clean_toggle_row_props(
                        ToggleRowProps {
                            id: "toggle-hide-screen-capture",
                            label: &t!("settings.vault_privacy.hide_screen_capture"),
                            sublabel: &if supports_capture_protection {
                                t!("settings.vault_privacy.hide_screen_capture_sub")
                            } else {
                                t!("settings.vault_privacy.hide_screen_capture_unsupported")
                            },
                            enabled: supports_capture_protection && cfg.hide_from_screen_capture,
                            disabled: !supports_capture_protection,
                            motion: self.toggle_motion(
                                "toggle-hide-screen-capture",
                                supports_capture_protection && cfg.hide_from_screen_capture,
                            ),
                        },
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            if !supports_capture_protection {
                                return;
                            }
                            let updated = rt_capture.update_config(|c| {
                                c.hide_from_screen_capture = !c.hide_from_screen_capture;
                            });
                            let _ =
                                set_own_window_capture_protection(updated.hide_from_screen_capture);
                            this.trigger_toggle_motion(
                                "toggle-hide-screen-capture",
                                updated.hide_from_screen_capture,
                            );
                            cx.notify();
                        }),
                    ),
                    clean_toggle_row(
                        "toggle-ignore-confidential",
                        &t!("settings.vault_privacy.ignore_confidential"),
                        &t!("settings.vault_privacy.ignore_confidential_sub"),
                        cfg.ignore_confidential_clipboard,
                        self.toggle_motion(
                            "toggle-ignore-confidential",
                            cfg.ignore_confidential_clipboard,
                        ),
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            let updated = rt_conf.update_config(|c| {
                                c.ignore_confidential_clipboard = !c.ignore_confidential_clipboard
                            });
                            this.trigger_toggle_motion(
                                "toggle-ignore-confidential",
                                updated.ignore_confidential_clipboard,
                            );
                            cx.notify();
                        }),
                    ),
                    clean_toggle_row(
                        "toggle-filter-sensitive-secrets",
                        &t!("settings.vault_privacy.filter_sensitive_secrets"),
                        &t!("settings.vault_privacy.filter_sensitive_secrets_sub"),
                        cfg.filter_sensitive_secrets,
                        self.toggle_motion(
                            "toggle-filter-sensitive-secrets",
                            cfg.filter_sensitive_secrets,
                        ),
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            let updated = rt_secrets.update_config(|c| {
                                c.filter_sensitive_secrets = !c.filter_sensitive_secrets;
                            });
                            this.trigger_toggle_motion(
                                "toggle-filter-sensitive-secrets",
                                updated.filter_sensitive_secrets,
                            );
                            cx.notify();
                        }),
                    ),
                    clean_toggle_row(
                        "toggle-ignore-private-browsing",
                        &t!("settings.vault_privacy.ignore_private_browsing"),
                        &t!("settings.vault_privacy.ignore_private_browsing_sub"),
                        cfg.ignore_private_browsing,
                        self.toggle_motion(
                            "toggle-ignore-private-browsing",
                            cfg.ignore_private_browsing,
                        ),
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            let updated = rt_private.update_config(|c| {
                                c.ignore_private_browsing = !c.ignore_private_browsing;
                            });
                            this.trigger_toggle_motion(
                                "toggle-ignore-private-browsing",
                                updated.ignore_private_browsing,
                            );
                            cx.notify();
                        }),
                    ),
                    clean_toggle_row(
                        "toggle-restore-after-fill",
                        &t!("settings.vault_privacy.restore_clipboard"),
                        &t!("settings.vault_privacy.restore_clipboard_sub"),
                        cfg.restore_clipboard_after_autofill,
                        self.toggle_motion(
                            "toggle-restore-after-fill",
                            cfg.restore_clipboard_after_autofill,
                        ),
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            let updated = rt_rest.update_config(|c| {
                                c.restore_clipboard_after_autofill =
                                    !c.restore_clipboard_after_autofill
                            });
                            this.trigger_toggle_motion(
                                "toggle-restore-after-fill",
                                updated.restore_clipboard_after_autofill,
                            );
                            cx.notify();
                        }),
                    ),
                    clean_toggle_row(
                        "toggle-mask-sensitive-preview",
                        &t!("settings.vault_privacy.mask_sensitive"),
                        &t!("settings.vault_privacy.mask_sensitive_sub"),
                        cfg.mask_sensitive_preview,
                        self.toggle_motion(
                            "toggle-mask-sensitive-preview",
                            cfg.mask_sensitive_preview,
                        ),
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            let updated = rt_mask.update_config(|c| {
                                c.mask_sensitive_preview = !c.mask_sensitive_preview;
                            });
                            this.trigger_toggle_motion(
                                "toggle-mask-sensitive-preview",
                                updated.mask_sensitive_preview,
                            );
                            rt_mask.notify_ui(crate::state::UiEvent::HistoryUpdated);
                            cx.notify();
                        }),
                    ),
                ],
                glass,
            ))
            .child(section_header(
                &t!("settings.vault_privacy.otp_expire_title"),
                Some(
                    div()
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(glass.text_subtle)
                        .child(t!("settings.vault_privacy.otp_expire_sub").to_string())
                        .into_any_element(),
                ),
                glass,
            ))
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "otp-expire",
                    slot_widths: &full_w4,
                    track_height: 29.0,
                    pad_x: 2.5,
                    pad_y: 2.0,
                    slot_gap: 2.0,
                    font_px: 10.5,
                    monospace: false,
                    active_index: otp_idx,
                },
                OTP_EXPIRE_OPTIONS
                    .iter()
                    .map(|&(secs, key)| {
                        let rt = Rc::clone(&rt_otp);
                        (
                            t!(key).to_string(),
                            Rc::new(cx.listener(move |_, _, _, cx| {
                                rt.update_config(|c| c.auto_expire_otp_seconds = secs);
                                cx.notify();
                            })) as SegmentClickHandler,
                        )
                    })
                    .collect(),
                &self.otp_expire_pill_spring,
                glass,
            ))
            .child(self.render_ignore_regex_header(glass, cx))
            .child(self.render_ignore_regex_group(cfg, glass, cx))
            .child(self.render_blacklist_header(glass, cx))
            .child(self.render_blacklist_group(cfg, glass, cx))
            .into_any_element()
    }

    fn render_ignore_regex_header(
        &self,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        section_header(
            &t!("settings.vault_privacy.ignore_regex_title"),
            Some(
                div()
                    .id("regex-toggle-add-btn")
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .line_height(px(14.0))
                    .font_weight(ui_weight_bold())
                    .text_color(glass.accent_text)
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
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
            glass,
        )
    }

    fn render_ignore_regex_group(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(11.0, 13.0, 8.0, glass)
            .when(self.ignore_regex_adding, |el| {
                el.child(
                    div()
                        .w_full()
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
                                    pill_input_well(26.0, glass).flex_1().min_w_0().child(
                                        input_shield(
                                            "regex-input-shield",
                                            Input::new(&self.ignore_regex_input)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .text_size(px(10.5))
                                                .into_any_element(),
                                        ),
                                    ),
                                )
                                .child(primary_cta_pill(
                                    "regex-add-submit-btn",
                                    t!("preview.alias_save").to_string(),
                                    26.0,
                                    false,
                                    glass,
                                    cx.listener(|this, _, win, cx| {
                                        this.submit_ignore_regex_rule(win, cx);
                                    }),
                                )),
                        )
                        .when_some(self.ignore_regex_error.clone(), |d, err| {
                            d.child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(glass.danger_text)
                                    .child(err),
                            )
                        }),
                )
            })
            .child(div().w_full().flex().flex_wrap().gap(px(7.0)).children(
                cfg.ignore_regex_rules.iter().enumerate().map(|(idx, pat)| {
                    let pat_cmp = pat.clone();
                    let rt_rm = Rc::clone(&self.runtime);
                    div()
                        .id(SharedString::from(format!("regex-chip-{idx}")))
                        .cursor_pointer()
                        .h(px(26.0))
                        .pl(px(11.0))
                        .pr(px(9.0))
                        .rounded_full()
                        .bg(glass.keycap_bg)
                        .border(px(0.5))
                        .border_color(glass.hairline_border)
                        .hover(|s| s.bg(glass.close_btn_hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            reset_blind_drag_click_guard();
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !was_blind_drag_consumed() {
                                rt_rm.update_config(|c| {
                                    c.ignore_regex_rules.retain(|item| item != &pat_cmp);
                                });
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(10.0))
                                .line_height(px(13.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(glass.text_body)
                                .child(pat.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .text_color(glass.text_subtle)
                                .child("×"),
                        )
                }),
            ))
            .into_any_element()
    }

    fn render_passphrase_form(
        &self,
        has_envelope: bool,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(10.0, 13.0, 7.0, glass)
            .when(has_envelope, |g| {
                g.child(
                    pill_input_well(28.0, glass).w_full().child(input_shield(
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
                    .gap(px(7.0))
                    .child(
                        pill_input_well(28.0, glass)
                            .flex_1()
                            .min_w_0()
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
                    .child(primary_cta_pill(
                        "vault-save-pass-btn",
                        t!("preview.alias_save").to_string(),
                        28.0,
                        false,
                        glass,
                        cx.listener(|this, _, win, cx| {
                            this.submit_vault_passphrase_change(win, cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_blacklist_header(
        &self,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        section_header(
            &t!("settings.vault_privacy.blacklist_title"),
            Some(
                div()
                    .id("bl-toggle-add-btn")
                    .cursor_pointer()
                    .text_size(px(10.5))
                    .line_height(px(14.0))
                    .font_weight(ui_weight_bold())
                    .text_color(glass.accent_text)
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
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
                    .child(t!("settings.vault_privacy.select_app").to_string())
                    .into_any_element(),
            ),
            glass,
        )
    }

    fn render_blacklist_group(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(11.0, 13.0, 8.0, glass)
            .when(self.blacklist_adding, |el| {
                let available_apps = filter_available_apps(&self.running_apps, &cfg.app_blacklist);
                el.child(
                    div()
                        .w_full()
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
                                    pill_input_well(26.0, glass).flex_1().min_w_0().child(
                                        input_shield(
                                            "bl-input-shield",
                                            Input::new(&self.blacklist_input)
                                                .appearance(false)
                                                .bordered(false)
                                                .focus_bordered(false)
                                                .text_size(px(10.5))
                                                .into_any_element(),
                                        ),
                                    ),
                                )
                                .child(secondary_pill(
                                    "bl-browse-app-btn",
                                    t!("settings.vault_privacy.blacklist_browse_app").to_string(),
                                    26.0,
                                    true,
                                    glass,
                                    cx.listener(|this, _, _, cx| {
                                        this.open_blacklist_app_picker(cx);
                                    }),
                                )),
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
                                            .px(px(9.0))
                                            .py(px(3.5))
                                            .rounded_full()
                                            .bg(glass.accent_soft_bg)
                                            .hover(|s| s.bg(glass.close_btn_hover_bg))
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(glass.accent_text)
                                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                                reset_blind_drag_click_guard();
                                            })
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
            .child(div().w_full().flex().flex_wrap().gap(px(7.0)).children(
                cfg.app_blacklist.iter().enumerate().map(|(idx, app)| {
                    let app_cmp = app.clone();
                    let rt_rm = Rc::clone(&self.runtime);
                    div()
                        .id(SharedString::from(format!("bl-chip-{idx}")))
                        .cursor_pointer()
                        .h(px(26.0))
                        .pl(px(11.0))
                        .pr(px(9.0))
                        .rounded_full()
                        .bg(glass.keycap_bg)
                        .border(px(0.5))
                        .border_color(glass.hairline_border)
                        .hover(|s| s.bg(glass.close_btn_hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            reset_blind_drag_click_guard();
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !was_blind_drag_consumed() {
                                rt_rm.update_config(|c| {
                                    c.app_blacklist.retain(|item| item != &app_cmp);
                                });
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(glass.text_body)
                                .child(app.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .text_color(glass.text_subtle)
                                .child("×"),
                        )
                }),
            ))
            .into_any_element()
    }
}

fn format_timeout_option(mins: u32, locale: Locale) -> String {
    match locale {
        Locale::ZhCn => format!("{mins} 分钟"),
        Locale::EnUs => format!("{mins} min"),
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
    clipboardx_core::validate_ignore_regex(trimmed)
        .map_err(IgnoreRegexValidationError::InvalidSyntax)?;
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
