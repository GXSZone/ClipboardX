//! Privacy & Filter preferences page covering screen-capture protection, secret
//! and private-window filtering (enabled out of the box), sensitive credential masking,
//! OTP auto-expiration, bounded ignore-regex chips, and application blacklist management.

use std::rc::Rc;

use cbx_domain::{AppConfig, LayoutSpec};
use cbx_ui_primitives::{ThemePalette, reset_blind_drag_click_guard, was_blind_drag_consumed};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, MouseButton, SharedString, Window, div, px};

use cbx_ipc::host::UiEvent;
use cbx_ui_core::focus_driver::focus_text_input;
use cbx_ui_core::platform_bridge::ui_weight_bold;

use super::SettingsView;
use super::shared::{
    SegmentedTrackSpec, SettingsTypography, bento_horizontal_card, bento_subcard,
    bento_switch_card, card_action_btn, colored_removable_chip, recessed_input_slot, sec_head,
    sec_pill_btn, spx, two_col_row,
};

const MAX_IGNORE_REGEX_PATTERN_BYTES: usize = 512;

const OTP_EXPIRE_OPTIONS: &[(u32, &str)] = &[
    (0, "settings.vault_privacy.otp_expire_off"),
    (60, "settings.vault_privacy.otp_expire_60s"),
    (180, "settings.vault_privacy.otp_expire_180s"),
    (300, "settings.vault_privacy.otp_expire_300s"),
];

/// Validation error returned when adding a custom ignore regular-expression rule.
#[derive(Debug, Clone, PartialEq, Eq)]
enum IgnoreRegexValidationError {
    Empty,
    TooLong,
    Duplicate,
    InvalidSyntax(String),
}

impl SettingsView {
    pub(super) fn submit_ignore_regex_rule(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = self.privacy.ignore_regex_input.read(cx).value().to_string();
        let mut candidate_list = self
            .runtime
            .config()
            .snapshot_config()
            .portable
            .ignore_regex_rules
            .clone();
        match validate_and_push_ignore_regex(&mut candidate_list, &raw) {
            Ok(added) => {
                self.runtime.config().update_config(|cfg| {
                    let _ = validate_and_push_ignore_regex(
                        &mut cfg.portable.ignore_regex_rules,
                        &added,
                    );
                });
                self.privacy
                    .ignore_regex_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.privacy.ignore_regex_error = None;
                self.privacy.ignore_regex_adding = false;
            }
            Err(err) => {
                self.privacy.ignore_regex_error = Some(format_ignore_regex_error(&err));
            }
        }
        cx.notify();
    }

    pub(super) fn submit_ignored_window_title_rule(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = self.privacy.ignore_title_input.read(cx).value().to_string();
        let trimmed = raw.trim().to_owned();
        if !trimmed.is_empty() {
            self.runtime.config().update_config(|cfg| {
                push_unique_ignored_window_title(&mut cfg.portable.ignored_window_titles, trimmed);
            });
            self.privacy
                .ignore_title_input
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.privacy.ignore_title_adding = false;
            cx.notify();
        }
    }

    pub(super) fn open_blacklist_app_picker(&mut self, cx: &mut Context<'_, Self>) {
        self.prompt_single_path(
            true,
            false,
            cbx_config::t!("settings.vault_privacy.blacklist_browse_prompt").into_owned(),
            cx,
            |view, path, cx| {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let name = stem.trim().to_owned();
                    if !name.is_empty() {
                        view.runtime.config().update_config(|cfg| {
                            push_unique_blacklist_app(&mut cfg.portable.app_blacklist, name);
                        });
                        view.privacy.blacklist_adding = false;
                        cx.notify();
                    }
                }
            },
        );
    }

    fn render_privacy_switch_rows(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement, AnyElement) {
        let s = cfg.ui_scale_factor();

        let capture_state = self.cached_capabilities.capture_protection_state();
        let supports_capture = capture_state.is_supported();
        let capture_sub = capture_state
            .reason_locale_key()
            .map(|k| cbx_config::i18n::translate(k).into_owned())
            .unwrap_or_else(|| {
                cbx_config::t!("settings.vault_privacy.screen_capture_short_sub").into_owned()
            });

        let rt_capture = Rc::clone(&self.runtime);
        let sw_row_1 = two_col_row(
            bento_switch_card(
                "toggle-hide-screen-capture",
                &cbx_config::t!("settings.vault_privacy.screen_capture_label"),
                &capture_sub,
                supports_capture && cfg.portable.hide_from_screen_capture,
                !supports_capture,
                s,
                palette,
                cx.listener(move |this, _, _, cx| {
                    if !supports_capture {
                        return;
                    }
                    let next_enabled = !rt_capture
                        .config()
                        .snapshot_config()
                        .portable
                        .hide_from_screen_capture;
                    let applied = rt_capture
                        .platform
                        .window_frame
                        .set_main_window_capture_protection(next_enabled);
                    if !applied {
                        tracing::warn!(
                            target_enabled = next_enabled,
                            "screen capture protection application rejected by OS window backend"
                        );
                        this.show_feedback_toast(
                            cbx_config::t!("settings.vault_privacy.screen_capture_apply_failed")
                                .into_owned(),
                            true,
                            cx,
                        );
                        return;
                    }
                    rt_capture.config().update_config(|c| {
                        c.portable.hide_from_screen_capture = next_enabled;
                    });
                    cx.notify();
                }),
            ),
            self.config_switch_card(
                "toggle-filter-sensitive-secrets",
                &cbx_config::t!("settings.vault_privacy.skip_secrets_label"),
                &cbx_config::t!("settings.vault_privacy.skip_secrets_short_sub"),
                cfg.portable.filter_sensitive_secrets,
                false,
                s,
                palette,
                cx,
                |c| c.portable.filter_sensitive_secrets = !c.portable.filter_sensitive_secrets,
            ),
            8.0,
            s,
        );

        let sw_row_2 = two_col_row(
            self.config_switch_card(
                "toggle-ignore-confidential",
                &cbx_config::t!("settings.vault_privacy.confidential_flag_label"),
                &cbx_config::t!("settings.vault_privacy.confidential_flag_sub"),
                cfg.portable.ignore_confidential_clipboard,
                false,
                s,
                palette,
                cx,
                |c| {
                    c.portable.ignore_confidential_clipboard =
                        !c.portable.ignore_confidential_clipboard
                },
            ),
            self.config_switch_card(
                "toggle-ignore-private-browsing",
                &cbx_config::t!("settings.vault_privacy.private_browsing_label"),
                &cbx_config::t!("settings.vault_privacy.private_browsing_short_sub"),
                cfg.portable.ignore_private_browsing,
                false,
                s,
                palette,
                cx,
                |c| c.portable.ignore_private_browsing = !c.portable.ignore_private_browsing,
            ),
            8.0,
            s,
        );

        let rt_mask = Rc::clone(&self.runtime);
        let sw_row_3 = two_col_row(
            bento_switch_card(
                "toggle-mask-sensitive-preview",
                &cbx_config::t!("settings.vault_privacy.mask_preview_label"),
                &cbx_config::t!("settings.vault_privacy.mask_sensitive_sub"),
                cfg.portable.mask_sensitive_preview,
                false,
                s,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_mask.config().update_config(|c| {
                        c.portable.mask_sensitive_preview = !c.portable.mask_sensitive_preview;
                    });
                    rt_mask.shell().notify_ui(UiEvent::HistoryUpdated);
                    cx.notify();
                }),
            ),
            self.config_switch_card(
                "toggle-capture-file-manager-files",
                &cbx_config::t!("settings.vault_privacy.capture_file_manager_files"),
                &cbx_config::t!("settings.vault_privacy.capture_file_manager_files_sub"),
                cfg.portable.capture_file_manager_files,
                false,
                s,
                palette,
                cx,
                |c| c.portable.capture_file_manager_files = !c.portable.capture_file_manager_files,
            ),
            8.0,
            s,
        );
        (sw_row_1, sw_row_2, sw_row_3)
    }

    fn render_otp_expire_card(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let otp_spec = SegmentedTrackSpec {
            pill_pad_y: 3.5,
            pill_pad_x: 7.0,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        bento_horizontal_card(
            &cbx_config::t!("settings.vault_privacy.otp_expire_title"),
            None,
            Some(&cbx_config::t!("settings.vault_privacy.otp_expire_sub")),
            self.config_enum_segmented(
                "otp-expire-seg",
                otp_spec,
                bold,
                palette,
                cfg.portable.auto_expire_otp_seconds,
                OTP_EXPIRE_OPTIONS
                    .iter()
                    .copied()
                    .map(|(secs, key)| (cbx_config::t!(key).into_owned(), secs)),
                |c, secs| c.portable.auto_expire_otp_seconds = secs,
                cx,
            ),
            SettingsTypography::CARD_PAD_Y,
            12.0,
            11.0,
            s,
            palette,
        )
    }

    fn render_ignore_regex_section(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement) {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let add_regex_pill = sec_pill_btn(
            "regex-toggle-add-btn",
            &cbx_config::t!("settings.vault_privacy.ignore_regex_add"),
            palette.bg_selected,
            palette.accent_blue,
            Some(bold),
            s,
            cx.listener(|this, _, window, cx| {
                let pending = this
                    .privacy
                    .ignore_regex_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_owned();
                if !pending.is_empty() {
                    this.submit_ignore_regex_rule(window, cx);
                } else {
                    this.privacy.ignore_regex_adding = true;
                    this.privacy.ignore_regex_error = None;
                    focus_text_input(&this.privacy.ignore_regex_input, None, window, cx);
                    cx.notify();
                }
            }),
        );

        let regex_card = bento_subcard(
            10.0,
            12.0,
            7.5,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .child(recessed_input_slot(
            "regex-input-shield",
            &self.privacy.ignore_regex_input,
            26.0,
            SettingsTypography::CONTROL_LABEL_PX,
            true,
            None,
            s,
            palette,
        ))
        .when_some(self.privacy.ignore_regex_error.clone(), |el, err| {
            el.child(
                div()
                    .text_size(px(spx(s, SettingsTypography::HINT_PX)))
                    .line_height(px(spx(s, SettingsTypography::HINT_LH)))
                    .text_color(palette.accent_red)
                    .child(err),
            )
        })
        .when(!cfg.portable.ignore_regex_rules.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(spx(s, 6.0)))
                    .children(cfg.portable.ignore_regex_rules.iter().enumerate().map(
                        |(idx, pat)| {
                            let pat_cmp = pat.clone();
                            let rt_rm = Rc::clone(&self.runtime);
                            colored_removable_chip(
                                SharedString::from(format!("regex-chip-{idx}")),
                                format!("{pat}  ×"),
                                palette.accent_purple_soft,
                                palette.accent_purple,
                                true,
                                SettingsTypography::BADGE_PX,
                                s,
                                cx.listener(move |_, _, _, cx| {
                                    rt_rm.config().update_config(|c| {
                                        c.portable
                                            .ignore_regex_rules
                                            .retain(|item| item != &pat_cmp);
                                    });
                                    cx.notify();
                                }),
                            )
                        },
                    )),
            )
        })
        .into_any_element();
        (add_regex_pill, regex_card)
    }

    fn render_ignored_titles_section(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement) {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let add_title_pill = sec_pill_btn(
            "title-toggle-add-btn",
            &cbx_config::t!("settings.vault_privacy.ignore_titles_add"),
            palette.bg_selected,
            palette.accent_blue,
            Some(bold),
            s,
            cx.listener(|this, _, window, cx| {
                let pending = this
                    .privacy
                    .ignore_title_input
                    .read(cx)
                    .value()
                    .trim()
                    .to_owned();
                if !pending.is_empty() {
                    this.submit_ignored_window_title_rule(window, cx);
                } else {
                    this.privacy.ignore_title_adding = true;
                    focus_text_input(&this.privacy.ignore_title_input, None, window, cx);
                    cx.notify();
                }
            }),
        );

        let title_card = bento_subcard(
            10.0,
            12.0,
            7.5,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .child(recessed_input_slot(
            "title-input-shield",
            &self.privacy.ignore_title_input,
            26.0,
            SettingsTypography::CONTROL_LABEL_PX,
            false,
            None,
            s,
            palette,
        ))
        .when(!cfg.portable.ignored_window_titles.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(spx(s, 6.0)))
                    .children(cfg.portable.ignored_window_titles.iter().enumerate().map(
                        |(idx, kw)| {
                            let kw_cmp = kw.clone();
                            let rt_rm = Rc::clone(&self.runtime);
                            colored_removable_chip(
                                SharedString::from(format!("title-chip-{idx}")),
                                format!("{kw}  ×"),
                                palette.accent_amber_soft,
                                palette.accent_amber_ink,
                                false,
                                SettingsTypography::BADGE_PX,
                                s,
                                cx.listener(move |_, _, _, cx| {
                                    rt_rm.config().update_config(|c| {
                                        c.portable
                                            .ignored_window_titles
                                            .retain(|item| item != &kw_cmp);
                                    });
                                    cx.notify();
                                }),
                            )
                        },
                    )),
            )
        })
        .into_any_element();
        (add_title_pill, title_card)
    }

    fn render_app_blacklist_section(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement) {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let rt_preset = Rc::clone(&self.runtime);
        let blacklist_actions = div()
            .flex()
            .items_center()
            .gap(px(spx(s, 6.0)))
            .child(sec_pill_btn(
                "bl-fill-presets-btn",
                &cbx_config::t!("settings.vault_privacy.blacklist_fill_presets"),
                palette.bg_selected,
                palette.accent_blue,
                Some(bold),
                s,
                cx.listener(move |_, _, _, cx| {
                    rt_preset.config().update_config(|c| {
                        for app in AppConfig::preset_password_manager_blacklist() {
                            push_unique_blacklist_app(&mut c.portable.app_blacklist, app);
                        }
                    });
                    cx.notify();
                }),
            ))
            .child(sec_pill_btn(
                "bl-browse-app-btn",
                &cbx_config::t!("settings.vault_privacy.blacklist_browse_app"),
                palette.bg_control_secondary,
                palette.text_secondary,
                None,
                s,
                cx.listener(|this, _, _, cx| {
                    this.open_blacklist_app_picker(cx);
                }),
            ))
            .into_any_element();

        let available_apps =
            filter_available_apps(&self.privacy.running_apps, &cfg.portable.app_blacklist);
        let blacklist_card = self.render_app_blacklist_card(cfg, available_apps, palette, cx);
        (blacklist_actions, blacklist_card)
    }

    fn render_app_blacklist_card(
        &self,
        cfg: &AppConfig,
        available_apps: Vec<String>,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        bento_subcard(9.0, 11.0, 7.0, LayoutSpec::SETTINGS_CARD_RADIUS, s, palette)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .children(
                        cfg.portable
                            .app_blacklist
                            .iter()
                            .enumerate()
                            .map(|(idx, app)| {
                                let app_cmp = app.clone();
                                let rt_rm = Rc::clone(&self.runtime);
                                colored_removable_chip(
                                    SharedString::from(format!("bl-chip-{idx}")),
                                    format!("{app} ×"),
                                    palette.bg_selected,
                                    palette.accent_blue,
                                    false,
                                    SettingsTypography::BADGE_PX,
                                    s,
                                    cx.listener(move |_, _, _, cx| {
                                        rt_rm.config().update_config(|c| {
                                            c.portable
                                                .app_blacklist
                                                .retain(|item| item != &app_cmp);
                                        });
                                        cx.notify();
                                    }),
                                )
                            }),
                    )
                    .child(sec_pill_btn(
                        "bl-toggle-add-btn",
                        &cbx_config::t!("settings.vault_privacy.add_btn"),
                        palette.bg_selected,
                        palette.accent_blue,
                        Some(bold),
                        s,
                        cx.listener(|this, _, window, cx| {
                            this.privacy.blacklist_adding = !this.privacy.blacklist_adding;
                            if this.privacy.blacklist_adding {
                                this.privacy.running_apps = this
                                    .runtime
                                    .platform
                                    .window_focus
                                    .list_running_desktop_apps();
                                focus_text_input(&this.privacy.blacklist_input, None, window, cx);
                            }
                            cx.notify();
                        }),
                    )),
            )
            .when(self.privacy.blacklist_adding, |el| {
                let rt_submit = Rc::clone(&self.runtime);
                el.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(spx(s, 6.0)))
                        .child(div().flex_1().min_w_0().child(recessed_input_slot(
                            "bl-input-shield",
                            &self.privacy.blacklist_input,
                            26.0,
                            SettingsTypography::CONTROL_LABEL_PX,
                            false,
                            None,
                            s,
                            palette,
                        )))
                        .child(card_action_btn(
                            "bl-input-submit-btn",
                            &cbx_config::t!("preview.alias_save"),
                            26.0,
                            10.0,
                            SettingsTypography::CONTROL_LABEL_PX,
                            palette.accent_blue,
                            palette.accent_on_primary,
                            FontWeight::MEDIUM,
                            false,
                            false,
                            s,
                            cx.listener(move |this, _, win, cx| {
                                let raw = this
                                    .privacy
                                    .blacklist_input
                                    .read(cx)
                                    .value()
                                    .trim()
                                    .to_owned();
                                if !raw.is_empty() {
                                    rt_submit.config().update_config(|c| {
                                        push_unique_blacklist_app(
                                            &mut c.portable.app_blacklist,
                                            raw,
                                        );
                                    });
                                    this.privacy
                                        .blacklist_input
                                        .update(cx, |st, cx| st.set_value("", win, cx));
                                    this.privacy.blacklist_adding = false;
                                    cx.notify();
                                }
                            }),
                        )),
                )
                .when(!available_apps.is_empty(), |card| {
                    card.child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .gap(px(spx(s, 5.0)))
                            .children(available_apps.into_iter().take(12).enumerate().map(
                                |(idx, app)| {
                                    let rt_add = Rc::clone(&self.runtime);
                                    let chip_label = format!("+ {app}");
                                    div()
                                        .id(SharedString::from(format!("bl-pick-{idx}")))
                                        .cursor_pointer()
                                        .rounded(px(spx(s, 5.0)))
                                        .bg(palette.bg_surface)
                                        .hover(|st| st.bg(palette.bg_selected))
                                        .py(px(spx(s, 3.5)))
                                        .px(px(spx(s, 7.5)))
                                        .text_size(px(spx(s, SettingsTypography::HINT_PX)))
                                        .line_height(px(spx(s, SettingsTypography::HINT_LH)))
                                        .text_color(palette.text_secondary)
                                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                                            reset_blind_drag_click_guard();
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if was_blind_drag_consumed() {
                                                return;
                                            }
                                            let name = app.clone();
                                            rt_add.config().update_config(|c| {
                                                push_unique_blacklist_app(
                                                    &mut c.portable.app_blacklist,
                                                    name,
                                                );
                                            });
                                            this.privacy.blacklist_adding = false;
                                            cx.notify();
                                        }))
                                        .child(chip_label)
                                },
                            )),
                    )
                })
            })
            .into_any_element()
    }

    /// Renders the Privacy & Filter settings page.
    pub(super) fn render_privacy_filter(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();

        let (sw_row_1, sw_row_2, sw_row_3) = self.render_privacy_switch_rows(cfg, palette, cx);

        let otp_card = self.render_otp_expire_card(cfg, palette, cx);

        let (add_regex_pill, regex_card) = self.render_ignore_regex_section(cfg, palette, cx);

        let (add_title_pill, title_card) = self.render_ignored_titles_section(cfg, palette, cx);

        let (blacklist_actions, blacklist_card) =
            self.render_app_blacklist_section(cfg, palette, cx);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(sec_head(
                &cbx_config::t!("settings.vault_privacy.section_privacy_head"),
                None,
                s,
                palette,
            ))
            .child(sw_row_1)
            .child(sw_row_2)
            .child(sw_row_3)
            .child(otp_card)
            .child(sec_head(
                &cbx_config::t!("settings.vault_privacy.ignore_regex_title"),
                Some(add_regex_pill),
                s,
                palette,
            ))
            .child(regex_card)
            .child(sec_head(
                &cbx_config::t!("settings.vault_privacy.ignore_titles_title"),
                Some(add_title_pill),
                s,
                palette,
            ))
            .child(title_card)
            .child(sec_head(
                &cbx_config::t!("settings.vault_privacy.blacklist_title"),
                Some(blacklist_actions),
                s,
                palette,
            ))
            .child(blacklist_card)
            .into_any_element()
    }
}

/// Validates a candidate ignore regular expression against safety bounds and syntax rules,
/// appending it to `rules` on success.
fn validate_and_push_ignore_regex(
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
    cbx_content::validate_ignore_regex(trimmed)
        .map_err(IgnoreRegexValidationError::InvalidSyntax)?;
    let owned = trimmed.to_owned();
    rules.push(owned.clone());
    Ok(owned)
}

fn format_ignore_regex_error(err: &IgnoreRegexValidationError) -> String {
    match err {
        IgnoreRegexValidationError::Empty => {
            cbx_config::t!("settings.vault_privacy.ignore_regex_empty").into_owned()
        }
        IgnoreRegexValidationError::TooLong => {
            cbx_config::t!("settings.vault_privacy.ignore_regex_too_long").into_owned()
        }
        IgnoreRegexValidationError::Duplicate => {
            cbx_config::t!("settings.vault_privacy.ignore_regex_duplicate").into_owned()
        }
        IgnoreRegexValidationError::InvalidSyntax(reason) => cbx_config::t!(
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

pub(super) fn push_unique_ignored_window_title(
    titles: &mut Vec<String>,
    candidate: String,
) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty()
        || titles
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
    {
        return false;
    }
    titles.push(trimmed.to_owned());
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
    fn blacklist_helpers_deduplicate_case_insensitively_and_apply_presets() {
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

        for preset in AppConfig::preset_password_manager_blacklist() {
            push_unique_blacklist_app(&mut list, preset);
        }
        assert_eq!(list.len(), 11);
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

    #[test]
    fn counterexample_ignored_window_titles_deduplicate_and_ignore_blank_input() {
        let mut titles = Vec::new();
        assert!(!push_unique_ignored_window_title(
            &mut titles,
            "   ".to_owned()
        ));
        assert!(push_unique_ignored_window_title(
            &mut titles,
            " Banking Portal ".to_owned()
        ));
        assert!(!push_unique_ignored_window_title(
            &mut titles,
            "banking portal".to_owned()
        ));
        assert!(push_unique_ignored_window_title(
            &mut titles,
            "工资单".to_owned()
        ));
        assert_eq!(titles, vec!["Banking Portal", "工资单"]);
    }
}
