//! Per-application paste customization rules UI inside the General & Paste settings page,
//! syncing user overrides directly into the live `QuirkEngine` and per-app format resolver.

use std::rc::Rc;

use cbx_domain::{AppConfig, AppPasteFormatMode, AppPasteRule, AppPasteShortcutMode, LayoutSpec};
use cbx_ui_primitives::{
    ThemePalette, mono_font_family, reset_blind_drag_click_guard, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, Hsla, MouseButton, SharedString, Window, div,
    px,
};

use cbx_ui_core::focus_driver::focus_text_input;
use cbx_ui_core::platform_bridge::ui_weight_bold;

use super::SettingsView;
use super::shared::{
    SettingsTypography, bento_subcard, recessed_input_slot, sec_head, sec_pill_btn, spx,
};

fn normalize_app_rule_pattern(raw: &str) -> String {
    raw.trim().to_owned()
}

fn next_format_mode(cur: AppPasteFormatMode) -> AppPasteFormatMode {
    match cur {
        AppPasteFormatMode::FollowDefault => AppPasteFormatMode::ForcePlainText,
        AppPasteFormatMode::ForcePlainText => AppPasteFormatMode::PreferRichAndNative,
        AppPasteFormatMode::PreferRichAndNative => AppPasteFormatMode::FollowDefault,
    }
}

fn next_shortcut_mode(cur: AppPasteShortcutMode) -> AppPasteShortcutMode {
    match cur {
        AppPasteShortcutMode::AutoQuirk => AppPasteShortcutMode::PrimaryV,
        AppPasteShortcutMode::PrimaryV => AppPasteShortcutMode::CtrlShiftV,
        AppPasteShortcutMode::CtrlShiftV => AppPasteShortcutMode::AutoQuirk,
    }
}

fn next_delay_preset(cur: u64) -> u64 {
    let presets = AppPasteRule::DELAY_PRESETS_MS;
    match presets.iter().position(|&ms| ms == cur) {
        Some(idx) => presets[(idx + 1) % presets.len()],
        None => 0,
    }
}

fn available_running_apps_for_rules<'a>(
    running: &'a [String],
    rules: &[AppPasteRule],
) -> Vec<&'a str> {
    running
        .iter()
        .map(String::as_str)
        .filter(|candidate| {
            let cand_trim = candidate.trim();
            !cand_trim.is_empty()
                && !rules
                    .iter()
                    .any(|r| r.app_pattern.trim().eq_ignore_ascii_case(cand_trim))
        })
        .take(6)
        .collect()
}

impl SettingsView {
    /// Commits a new per-application paste rule from `app_rule_input` (if non-empty and unique)
    /// and immediately refreshes the live `QuirkEngine`.
    pub(super) fn submit_app_paste_rule(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let pattern = normalize_app_rule_pattern(&self.app_rule_input.read(cx).value());
        if pattern.is_empty() {
            return;
        }
        self.runtime.config().mutate_app_paste_rules(|rules| {
            if !rules
                .iter()
                .any(|r| r.app_pattern.trim().eq_ignore_ascii_case(&pattern))
            {
                rules.push(AppPasteRule::new(pattern));
            }
        });
        self.app_rule_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_focus_app_rule_input(&self, window: &mut Window, cx: &mut gpui_kit::App) {
        focus_text_input(&self.app_rule_input, None, window, cx);
    }

    /// Renders the per-application paste customization section and rule rows.
    pub(super) fn render_app_paste_rules_section(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let add_btn = sec_pill_btn(
            "app-rule-add-btn",
            &cbx_config::t!("settings.app_rules.add_btn"),
            palette.bg_selected,
            palette.accent_blue,
            Some(bold),
            s,
            cx.listener(|this, _, window, cx| {
                let pending = this.app_rule_input.read(cx).value().trim().to_owned();
                if !pending.is_empty() {
                    this.submit_app_paste_rule(window, cx);
                } else {
                    focus_text_input(&this.app_rule_input, None, window, cx);
                    cx.notify();
                }
            }),
        );

        let running_candidates = available_running_apps_for_rules(
            &self.privacy.running_apps,
            &cfg.portable.app_paste_rules,
        );

        let mut card = bento_subcard(
            SettingsTypography::CARD_PAD_Y,
            13.0,
            7.5,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .id("app-paste-rules-card")
        .debug_selector(|| "app-paste-rules-card".to_owned())
        .child(
            div()
                .text_size(px(spx(s, SettingsTypography::CARD_SUBTITLE_PX)))
                .line_height(px(spx(s, SettingsTypography::CARD_SUBTITLE_LH)))
                .text_color(palette.text_tertiary)
                .child(cbx_config::t!("settings.app_rules.subtitle").into_owned()),
        )
        .child(recessed_input_slot(
            "app-rule-input-shield",
            &self.app_rule_input,
            27.0,
            SettingsTypography::CONTROL_LABEL_PX,
            false,
            None,
            s,
            palette,
        ));

        if !running_candidates.is_empty() {
            let mut running_row = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(spx(s, 5.5)))
                .child(
                    div()
                        .text_size(px(spx(s, SettingsTypography::HINT_PX)))
                        .line_height(px(spx(s, SettingsTypography::HINT_LH)))
                        .text_color(palette.text_tertiary)
                        .child(cbx_config::t!("settings.app_rules.pick_running").into_owned()),
                );

            for (idx, app_name) in running_candidates.into_iter().enumerate() {
                let target_app = app_name.to_owned();
                let label_app = format!("+ {app_name}");
                let rt_pick = Rc::clone(&self.runtime);
                running_row = running_row.child(
                    div()
                        .id(SharedString::from(format!("app-rule-running-{idx}")))
                        .cursor_pointer()
                        .rounded(px(spx(s, 5.0)))
                        .bg(palette.bg_control_secondary)
                        .hover(|st| {
                            st.bg(palette.accent_blue_soft)
                                .text_color(palette.accent_blue)
                        })
                        .py(px(spx(s, 2.5)))
                        .px(px(spx(s, 7.0)))
                        .text_size(px(spx(s, SettingsTypography::BADGE_PX)))
                        .line_height(px(spx(s, SettingsTypography::BADGE_LH)))
                        .text_color(palette.text_secondary)
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            reset_blind_drag_click_guard();
                        })
                        .on_click(cx.listener(move |_, _, _, cx| {
                            if !was_blind_drag_consumed() {
                                let name = target_app.clone();
                                rt_pick.config().mutate_app_paste_rules(|rules| {
                                    if !rules
                                        .iter()
                                        .any(|r| r.app_pattern.trim().eq_ignore_ascii_case(&name))
                                    {
                                        rules.push(AppPasteRule::new(name));
                                    }
                                });
                                cx.notify();
                            }
                        }))
                        .child(label_app),
                );
            }
            card = card.child(running_row);
        }

        if cfg.portable.app_paste_rules.is_empty() {
            card = card.child(
                div()
                    .text_size(px(spx(s, SettingsTypography::CONTROL_LABEL_PX)))
                    .line_height(px(spx(s, SettingsTypography::CONTROL_LABEL_LH)))
                    .text_color(palette.text_tertiary)
                    .child(cbx_config::t!("settings.app_rules.empty_hint").into_owned()),
            );
        } else {
            let mut rows_col = div().w_full().flex().flex_col().gap(px(spx(s, 5.0)));
            for (idx, rule) in cfg.portable.app_paste_rules.iter().enumerate() {
                rows_col =
                    rows_col.child(self.render_single_app_rule_row(idx, rule, s, palette, cx));
            }
            card = card.child(rows_col);
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(sec_head(
                &cbx_config::t!("settings.app_rules.section_title"),
                Some(add_btn),
                s,
                palette,
            ))
            .child(card)
            .into_any_element()
    }

    fn render_single_app_rule_row(
        &self,
        idx: usize,
        rule: &AppPasteRule,
        s: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let enabled = rule.enabled;
        let fmt_mode = rule.format_mode;
        let key_mode = rule.shortcut_mode;
        let delay_ms = rule.clamped_extra_delay_ms();

        let (fmt_bg, fmt_fg) = match fmt_mode {
            AppPasteFormatMode::FollowDefault => {
                (palette.bg_control_secondary, palette.text_secondary)
            }
            AppPasteFormatMode::ForcePlainText => (palette.accent_blue_soft, palette.accent_blue),
            AppPasteFormatMode::PreferRichAndNative => {
                (palette.accent_purple_soft, palette.accent_purple)
            }
        };
        let (key_bg, key_fg) = match key_mode {
            AppPasteShortcutMode::AutoQuirk => {
                (palette.bg_control_secondary, palette.text_secondary)
            }
            AppPasteShortcutMode::PrimaryV => (palette.accent_green_soft, palette.accent_green_ink),
            AppPasteShortcutMode::CtrlShiftV => {
                (palette.accent_amber_soft, palette.accent_amber_ink)
            }
        };

        let rt_toggle = Rc::clone(&self.runtime);
        let rt_fmt = Rc::clone(&self.runtime);
        let rt_key = Rc::clone(&self.runtime);
        let rt_delay = Rc::clone(&self.runtime);
        let rt_del = Rc::clone(&self.runtime);

        div()
            .id(SharedString::from(format!("app-rule-row-{idx}")))
            .w_full()
            .rounded(px(spx(s, 7.5)))
            .bg(palette.bg_surface)
            .when(!enabled, |el| el.opacity(0.56))
            .py(px(spx(s, 5.5)))
            .px(px(spx(s, 8.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 6.0)))
            .child(
                div()
                    .id(SharedString::from(format!("app-rule-enable-{idx}")))
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            rt_toggle.config().mutate_app_paste_rules(|rules| {
                                if let Some(r) = rules.get_mut(idx) {
                                    r.enabled = !r.enabled;
                                }
                            });
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .size(px(spx(s, 6.5)))
                            .rounded(px(999.0))
                            .flex_shrink_0()
                            .bg(if enabled {
                                palette.accent_blue
                            } else {
                                palette.text_placeholder
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(mono_font_family())
                            .text_size(px(spx(s, 10.5)))
                            .line_height(px(spx(s, 14.5)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(rule.app_pattern.clone()),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 4.0)))
                    .child(rule_pill_btn(
                        format!("app-rule-fmt-{idx}"),
                        cbx_config::i18n::translate(fmt_mode.i18n_key()).into_owned(),
                        fmt_bg,
                        fmt_fg,
                        SettingsTypography::BADGE_PX,
                        FontWeight::MEDIUM,
                        false,
                        s,
                        cx.listener(move |_, _, _, cx| {
                            rt_fmt.config().mutate_app_paste_rules(|rules| {
                                if let Some(r) = rules.get_mut(idx) {
                                    r.format_mode = next_format_mode(r.format_mode);
                                }
                            });
                            cx.notify();
                        }),
                    ))
                    .child(rule_pill_btn(
                        format!("app-rule-key-{idx}"),
                        cbx_config::i18n::translate(key_mode.i18n_key()).into_owned(),
                        key_bg,
                        key_fg,
                        SettingsTypography::BADGE_PX,
                        FontWeight::MEDIUM,
                        false,
                        s,
                        cx.listener(move |_, _, _, cx| {
                            rt_key.config().mutate_app_paste_rules(|rules| {
                                if let Some(r) = rules.get_mut(idx) {
                                    r.shortcut_mode = next_shortcut_mode(r.shortcut_mode);
                                }
                            });
                            cx.notify();
                        }),
                    ))
                    .child(rule_pill_btn(
                        format!("app-rule-delay-{idx}"),
                        cbx_config::t!("settings.app_rules.delay_label", ms = delay_ms)
                            .into_owned(),
                        palette.bg_control_secondary,
                        palette.text_tertiary,
                        SettingsTypography::BADGE_PX,
                        FontWeight::MEDIUM,
                        true,
                        s,
                        cx.listener(move |_, _, _, cx| {
                            rt_delay.config().mutate_app_paste_rules(|rules| {
                                if let Some(r) = rules.get_mut(idx) {
                                    r.extra_delay_ms = next_delay_preset(r.extra_delay_ms);
                                }
                            });
                            cx.notify();
                        }),
                    ))
                    .child(rule_pill_btn(
                        format!("app-rule-del-{idx}"),
                        "×".to_owned(),
                        palette.accent_red_soft,
                        palette.accent_red,
                        SettingsTypography::BADGE_PX,
                        FontWeight::SEMIBOLD,
                        false,
                        s,
                        cx.listener(move |_, _, _, cx| {
                            rt_del.config().mutate_app_paste_rules(|rules| {
                                if idx < rules.len() {
                                    let _ = rules.remove(idx);
                                }
                            });
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "rule pill helper binds id, label, colors, typography, scale, and click callback"
)]
fn rule_pill_btn(
    id: String,
    label: String,
    bg: Hsla,
    fg: Hsla,
    font_px: f32,
    weight: FontWeight,
    mono: bool,
    ui_scale: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .cursor_pointer()
        .rounded(px(spx(ui_scale, 5.0)))
        .bg(bg)
        .hover(|st| st.opacity(0.86))
        .py(px(spx(ui_scale, 2.5)))
        .px(px(spx(ui_scale, 6.0)))
        .when(mono, |el| el.font_family(mono_font_family()))
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, SettingsTypography::BADGE_LH)))
        .font_weight(weight)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_rule_cycles_and_running_app_deduplication_behave_deterministically() {
        assert_eq!(
            next_format_mode(AppPasteFormatMode::FollowDefault),
            AppPasteFormatMode::ForcePlainText
        );
        assert_eq!(
            next_format_mode(AppPasteFormatMode::ForcePlainText),
            AppPasteFormatMode::PreferRichAndNative
        );
        assert_eq!(
            next_format_mode(AppPasteFormatMode::PreferRichAndNative),
            AppPasteFormatMode::FollowDefault
        );

        assert_eq!(
            next_shortcut_mode(AppPasteShortcutMode::AutoQuirk),
            AppPasteShortcutMode::PrimaryV
        );
        assert_eq!(
            next_shortcut_mode(AppPasteShortcutMode::PrimaryV),
            AppPasteShortcutMode::CtrlShiftV
        );
        assert_eq!(
            next_shortcut_mode(AppPasteShortcutMode::CtrlShiftV),
            AppPasteShortcutMode::AutoQuirk
        );

        assert_eq!(next_delay_preset(0), 35);
        assert_eq!(next_delay_preset(35), 80);
        assert_eq!(next_delay_preset(80), 150);
        assert_eq!(next_delay_preset(150), 0);
        assert_eq!(next_delay_preset(999), 0);

        let running = vec![
            "WeChat".to_owned(),
            "Excel".to_owned(),
            "WezTerm".to_owned(),
        ];
        let rules = vec![AppPasteRule::new("wechat")];
        assert_eq!(
            available_running_apps_for_rules(&running, &rules),
            vec!["Excel", "WezTerm"]
        );
    }
}
