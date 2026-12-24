//! Extracted About & Updates display cards for the normal and update-available states.

use std::rc::Rc;
use std::sync::Arc;

use cbx_domain::{AppConfig, LayoutSpec, UpdateReleaseInfo};
use cbx_ui_primitives::{
    AppIcon, KitIcon, ThemePalette, app_icon, brand_app_icon, inter_font_family, kit_icon,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, Hsla, div, px};

use cbx_ipc::host::UpdateStatus;

use super::super::SettingsView;
use super::super::shared::{
    SettingsTitleStyle, SettingsTypography, card_action_btn, spx, title_subtitle_stack, tone_badge,
};
use super::{REPO_URL, external_pill_btn, tech_stack_card};

/// Plain view-model values needed to render the update-available summary card.
pub(super) struct AboutUpdateCardModel {
    pub(super) info: UpdateReleaseInfo,
    pub(super) is_checking: bool,
    pub(super) is_downloading: bool,
    pub(super) is_ready: bool,
    pub(super) is_external_manual: bool,
    pub(super) status_pill_label: String,
    pub(super) pill_bg: Hsla,
    pub(super) pill_fg: Hsla,
    pub(super) published_date: String,
    pub(super) primary_label: String,
}

impl SettingsView {
    /// Renders the brand banner with GitHub/credits buttons in the normal About view.
    pub(super) fn render_about_brand_card(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let system = &self.runtime.platform.system;
        div()
            .w_full()
            .min_h(px(spx(s, 62.0)))
            .rounded(px(spx(s, LayoutSpec::SETTINGS_CARD_RADIUS)))
            .bg(palette.bg_subcard)
            .py(px(spx(s, 12.0)))
            .px(px(spx(s, 14.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 12.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 12.0)))
                    .child(brand_app_icon(spx(s, 38.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(spx(s, 3.0)))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(spx(s, 6.0)))
                                    .child(
                                        div()
                                            .font_family(inter_font_family())
                                            .text_size(px(spx(s, 14.0)))
                                            .line_height(px(spx(s, 17.0)))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(palette.text_primary)
                                            .child("ClipboardX"),
                                    )
                                    .child(
                                        tone_badge(
                                            format!("v{}", env!("CARGO_PKG_VERSION")),
                                            palette.bg_selected,
                                            palette.accent_blue,
                                            9.0,
                                            FontWeight::BOLD,
                                            s,
                                        )
                                        .font_family(inter_font_family()),
                                    )
                                    .child(tone_badge(
                                        cbx_config::t!("settings.about.mit_oss_chip").into_owned(),
                                        palette.bg_surface,
                                        palette.text_tertiary,
                                        SettingsTypography::BADGE_PX,
                                        FontWeight::MEDIUM,
                                        s,
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(s, SettingsTypography::PAGE_SUBTITLE_PX)))
                                    .line_height(px(spx(s, SettingsTypography::PAGE_SUBTITLE_LH)))
                                    .text_color(palette.text_tertiary)
                                    .truncate()
                                    .child(
                                        cbx_config::t!("settings.about.zero_telemetry")
                                            .into_owned(),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .child(external_pill_btn(
                        "about-github-btn",
                        "GitHub ↗",
                        REPO_URL,
                        true,
                        Arc::clone(system),
                        s,
                        palette,
                    ))
                    .child(self.render_credits_btn(
                        "about-notices-btn",
                        cfg.portable.locale,
                        s,
                        palette,
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// Renders the update status card matching the current update state machine variant.
    pub(super) fn render_about_up_to_date_card(
        &self,
        update_state: &UpdateStatus,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let is_checking = matches!(update_state, UpdateStatus::Checking);
        let (icon_bg, icon_el, status_title, status_sub) = match update_state {
            UpdateStatus::Checking => (
                palette.bg_selected,
                app_icon(AppIcon::CheckUpdate, spx(s, 13.0), palette.accent_blue),
                cbx_config::t!("settings.about.checking").into_owned(),
                cbx_config::t!("settings.about.idle_title").into_owned(),
            ),
            UpdateStatus::Error(err) => (
                palette.accent_red_soft,
                kit_icon(KitIcon::CircleAlert, spx(s, 13.0), palette.accent_red),
                cbx_config::t!("settings.about.check_incomplete").into_owned(),
                err.clone(),
            ),
            UpdateStatus::AppliedPendingRelaunch(_) => (
                palette.accent_green_soft,
                kit_icon(KitIcon::Check, spx(s, 13.0), palette.accent_green),
                cbx_config::t!("settings.about.restarted_msg").into_owned(),
                cbx_config::t!("settings.about.idle_title").into_owned(),
            ),
            _ => (
                palette.accent_green_soft,
                kit_icon(KitIcon::Check, spx(s, 13.0), palette.accent_green),
                cbx_config::t!("settings.about.up_to_date_short").into_owned(),
                format!(
                    "v{} · {} · {}",
                    env!("CARGO_PKG_VERSION"),
                    self.cached_capabilities.display_label(),
                    cbx_config::t!("settings.about.idle_title")
                ),
            ),
        };

        let rt_check = Rc::clone(&self.runtime);
        let check_label = if is_checking {
            cbx_config::t!("settings.about.connecting_btn").into_owned()
        } else {
            cbx_config::t!("settings.about.check_now").into_owned()
        };

        div()
            .w_full()
            .min_h(px(spx(s, 49.0)))
            .rounded(px(spx(s, LayoutSpec::SETTINGS_CARD_RADIUS)))
            .bg(palette.bg_subcard)
            .py(px(spx(s, 11.0)))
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
                            .size(px(spx(s, 26.0)))
                            .rounded(px(spx(s, 7.0)))
                            .bg(icon_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon_el),
                    )
                    .child(title_subtitle_stack(
                        status_title,
                        Some(status_sub),
                        SettingsTitleStyle::Feature,
                        false,
                        s,
                        palette,
                    )),
            )
            .child(card_action_btn(
                "about-check-update-btn",
                &check_label,
                25.0,
                11.0,
                10.0,
                palette.bg_selected,
                palette.accent_blue,
                bold_weight,
                is_checking,
                false,
                s,
                cx.listener(move |_, _, _, cx| {
                    rt_check.updates().check_updates_manual();
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    /// Renders the compact single-line brand bar atop the update-discovered view.
    pub(super) fn render_about_update_brand_bar(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let system = &self.runtime.platform.system;
        div()
            .w_full()
            .min_h(px(spx(s, 36.0)))
            .rounded(px(spx(s, 9.0)))
            .bg(palette.bg_subcard)
            .py(px(spx(s, 7.0)))
            .px(px(spx(s, 10.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 8.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 8.0)))
                    .child(brand_app_icon(spx(s, 22.0)))
                    .child(
                        div()
                            .font_family(inter_font_family())
                            .text_size(px(spx(s, 11.5)))
                            .line_height(px(spx(s, 15.0)))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(format!("ClipboardX v{}", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(tone_badge(
                        cbx_config::t!("settings.about.mit_zero_telemetry_badge").into_owned(),
                        palette.bg_surface,
                        palette.text_tertiary,
                        SettingsTypography::BADGE_PX,
                        FontWeight::MEDIUM,
                        s,
                    )),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 5.0)))
                    .child(external_pill_btn(
                        "about-compact-github-btn",
                        "GitHub ↗",
                        REPO_URL,
                        true,
                        Arc::clone(system),
                        s,
                        palette,
                    ))
                    .child(self.render_credits_btn(
                        "about-compact-notices-btn",
                        cfg.portable.locale,
                        s,
                        palette,
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// Renders the main update-available card with header, summary well, actions, and hint.
    pub(super) fn render_about_update_card(
        &self,
        model: AboutUpdateCardModel,
        summary_well: AnyElement,
        s: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let is_external_manual = model.is_external_manual;
        let header_row = self.render_about_update_header_row(&model, s, bold_weight, palette, cx);
        let actions_row = self.render_about_update_actions_row(&model, s, bold_weight, palette, cx);
        div()
            .w_full()
            .rounded(px(spx(s, 11.0)))
            .bg(palette.bg_subcard)
            .py(px(spx(s, 10.0)))
            .px(px(spx(s, 12.0)))
            .flex()
            .flex_col()
            .gap(px(spx(s, 8.0)))
            .child(header_row)
            .child(summary_well)
            .child(actions_row)
            .when(is_external_manual, |card| {
                card.child(
                    div()
                        .w_full()
                        .font_family(inter_font_family())
                        .text_size(px(spx(s, SettingsTypography::CARD_SUBTITLE_PX)))
                        .line_height(px(spx(s, SettingsTypography::CARD_SUBTITLE_LH)))
                        .text_color(palette.text_tertiary)
                        .child(cbx_config::t!("settings.about.manual_update_hint").into_owned()),
                )
            })
            .into_any_element()
    }

    /// Renders the update status pill, publish date, and expand-release-notes button.
    fn render_about_update_header_row(
        &self,
        model: &AboutUpdateCardModel,
        s: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let status_pill_label = model.status_pill_label.clone();
        let published_date = model.published_date.clone();
        let pill_bg = model.pill_bg;
        let pill_fg = model.pill_fg;
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 8.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .child(
                        tone_badge(
                            status_pill_label,
                            pill_bg,
                            pill_fg,
                            9.0,
                            FontWeight::MEDIUM,
                            s,
                        )
                        .truncate(),
                    )
                    .when(!published_date.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .font_family(inter_font_family())
                                .text_size(px(spx(s, SettingsTypography::BADGE_PX)))
                                .line_height(px(spx(s, SettingsTypography::BADGE_LH)))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_tertiary)
                                .child(published_date),
                        )
                    }),
            )
            .child(card_action_btn(
                "about-expand-release-notes-btn",
                &cbx_config::t!("settings.about.expand_full_notes"),
                23.0,
                9.0,
                9.5,
                palette.accent_blue_soft,
                palette.accent_blue,
                bold_weight,
                false,
                false,
                s,
                cx.listener(|this, _, _, cx| {
                    this.release_notes_expanded = true;
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    /// Renders the primary update action plus later/ignore/recheck buttons.
    fn render_about_update_actions_row(
        &self,
        model: &AboutUpdateCardModel,
        s: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let primary_label = model.primary_label.clone();
        let is_downloading = model.is_downloading;
        let is_ready = model.is_ready;
        let is_checking = model.is_checking;
        let is_external_manual = model.is_external_manual;
        let rt_apply = Rc::clone(&self.runtime);
        let rt_dl = Rc::clone(&self.runtime);
        let rt_ignore = Rc::clone(&self.runtime);
        let rt_recheck = Rc::clone(&self.runtime);
        let on_close_later = Rc::clone(&self.on_close);
        let ignore_ver = model.info.version.clone();
        let dl_info = model.info.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(spx(s, 6.0)))
            .child(card_action_btn(
                "about-update-primary-btn",
                &primary_label,
                27.0,
                12.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.accent_blue,
                palette.accent_on_primary,
                bold_weight,
                is_downloading,
                false,
                s,
                cx.listener(move |this, _, _, cx| {
                    if is_external_manual {
                        let _ = rt_dl
                            .updates()
                            .open_external_release_page(&dl_info.release_url);
                    } else if is_ready {
                        match rt_apply.updates().apply_staged_update_and_handoff() {
                            Ok(true) => cx.quit(),
                            Ok(false) => {
                                this.show_feedback_toast(
                                    cbx_config::t!(
                                        "settings.about.diag_action_failed_toast",
                                        error = "staged update is not ready"
                                    )
                                    .into_owned(),
                                    true,
                                    cx,
                                );
                            }
                            Err(err) => {
                                this.show_feedback_toast(
                                    cbx_config::t!(
                                        "settings.about.diag_action_failed_toast",
                                        error = err.to_string()
                                    )
                                    .into_owned(),
                                    true,
                                    cx,
                                );
                            }
                        }
                    } else {
                        rt_dl.updates().download_update_async(dl_info.clone());
                    }
                    cx.notify();
                }),
            ))
            .when(!is_downloading, |row| {
                let later_cb = Rc::clone(&on_close_later);
                let ver_for_ignore = ignore_ver.clone();
                let rt_ig = Rc::clone(&rt_ignore);
                row.child(card_action_btn(
                    "about-update-later-btn",
                    &cbx_config::t!("settings.about.restart_later"),
                    27.0,
                    10.0,
                    SettingsTypography::CONTROL_LABEL_PX,
                    palette.bg_control_secondary,
                    palette.text_secondary,
                    FontWeight::MEDIUM,
                    false,
                    false,
                    s,
                    cx.listener(move |_, _, win, cx| {
                        later_cb(win, cx);
                    }),
                ))
                .child(card_action_btn(
                    "about-update-ignore-btn",
                    &cbx_config::t!("settings.about.ignore_version"),
                    27.0,
                    10.0,
                    SettingsTypography::CONTROL_LABEL_PX,
                    palette.bg_control_secondary,
                    palette.text_tertiary,
                    FontWeight::MEDIUM,
                    false,
                    false,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        rt_ig.updates().ignore_update_version(&ver_for_ignore);
                        this.release_notes_expanded = false;
                        cx.notify();
                    }),
                ))
            })
            .child(div().flex_1())
            .child(card_action_btn(
                "about-update-recheck-btn",
                &cbx_config::t!("settings.about.recheck_btn"),
                27.0,
                10.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.bg_control_secondary,
                palette.text_secondary,
                FontWeight::MEDIUM,
                is_checking || is_downloading,
                false,
                s,
                cx.listener(move |_, _, _, cx| {
                    rt_recheck.updates().check_updates_manual();
                    cx.notify();
                }),
            ))
            .into_any_element()
    }
}

/// Renders the three-column technology stack summary grid.
pub(super) fn render_about_stack_grid(
    ui_scale: f32,
    bold_weight: FontWeight,
    palette: &ThemePalette,
) -> AnyElement {
    let s = ui_scale;
    div()
        .w_full()
        .flex()
        .items_stretch()
        .gap(px(spx(s, 8.0)))
        .child(tech_stack_card(
            &cbx_config::t!("settings.about.stack_engine"),
            palette.bg_selected,
            palette.accent_blue,
            "Rust 2024 + GPUI",
            &cbx_config::t!("settings.about.stack_engine_val"),
            s,
            bold_weight,
            palette,
        ))
        .child(tech_stack_card(
            &cbx_config::t!("settings.about.stack_crypto"),
            palette.accent_green_soft,
            palette.accent_green_ink,
            &cbx_config::t!("settings.about.stack_crypto_val"),
            &cbx_config::t!("settings.about.stack_crypto_sub"),
            s,
            bold_weight,
            palette,
        ))
        .child(tech_stack_card(
            &cbx_config::t!("settings.about.stack_os"),
            palette.accent_purple_soft,
            palette.accent_purple,
            &cbx_config::t!("settings.about.stack_arch_val"),
            &cbx_config::t!("settings.about.stack_arch_sub"),
            s,
            bold_weight,
            palette,
        ))
        .into_any_element()
}
