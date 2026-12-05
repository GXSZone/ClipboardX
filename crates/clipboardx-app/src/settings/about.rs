use std::rc::Rc;

use clipboardx_model::{AppConfig, UpdateChannel, UpdateReleaseInfo};
use clipboardx_platform::open_external_url;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, Hsla, MouseButton, div, px};
use rust_i18n::t;

use crate::icons::{
    AppIcon, app_icon, brand_app_icon, reset_blind_drag_click_guard, was_blind_drag_consumed,
};
use crate::state::UpdateStatus;
use crate::theme::glass::with_alpha;
use crate::theme::{GlassTokens, ThemePalette, mono_font_family, ui_weight_bold};

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SlidingSegmentSpec, clean_toggle_row, divided_card, primary_cta_pill,
    secondary_pill, section_header, sliding_segment_bar, soft_group, status_green_capsule,
};

pub(super) const CHANNEL_SLOT_WIDTHS: [f32; 2] = [48.0, 40.0];

const REPO_URL: &str = "https://github.com/GXSZone/ClipboardX";
const ISSUES_URL: &str = "https://github.com/GXSZone/ClipboardX/issues";
const NOTICES_URL: &str = "https://github.com/GXSZone/ClipboardX/blob/main/LICENSE-MIT";

struct UpdateBannerSpec {
    bg: Hsla,
    border: Hsla,
    dot_fg: Hsla,
    text_fg: Hsla,
    text: String,
    trailing_badge: Option<String>,
    is_green_healthy: bool,
}

impl SettingsView {
    /// Renders About Open Source and signed update verification settings.
    pub(super) fn render_about_updates(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let caps = &self.cached_capabilities;
        let update_state = self.runtime.update_status();
        let update_strategy = self.cached_update_strategy;

        let env_warning = if caps.is_restricted_wayland() {
            Some(t!("settings.about.wayland_hint").to_string())
        } else if caps.requires_accessibility_permission() {
            Some(t!("settings.about.macos_ax_warn").to_string())
        } else if !update_strategy.supports_in_app_update() {
            Some(t!("settings.about.readonly_install_hint").to_string())
        } else {
            None
        };

        let active_release_info = update_state.release_info().cloned();
        let has_actionable_update = update_state.has_actionable_update();
        let banner = resolve_update_banner(&update_state, env_warning, palette, glass);
        let is_checking = matches!(update_state, UpdateStatus::Checking);
        let is_downloading = matches!(update_state, UpdateStatus::Downloading(_));
        let is_ready = matches!(update_state, UpdateStatus::ReadyToRestart { .. });

        let update_section = match active_release_info.clone() {
            Some(info) => {
                self.render_update_detail_card(info, banner, is_downloading, is_ready, glass, cx)
            }
            None => render_single_dot_status_strip(banner, glass),
        };

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(self.render_about_hero_card(
                active_release_info.as_ref(),
                has_actionable_update,
                is_checking,
                glass,
                cx,
            ))
            .child(update_section)
            .child(self.render_update_channel_group(cfg, glass, cx))
            .child(section_header(
                &format!(
                    "{} · {}",
                    t!("settings.about.oss_title"),
                    caps.display_label()
                ),
                Some(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.accent_text)
                        .child("MIT / Apache-2.0")
                        .into_any_element(),
                ),
                glass,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .child(external_link_btn(
                        "oss-repo-btn",
                        &t!("settings.about.repo_btn"),
                        REPO_URL,
                        glass,
                    ))
                    .child(external_link_btn(
                        "oss-issue-btn",
                        &t!("settings.about.issue_btn"),
                        ISSUES_URL,
                        glass,
                    ))
                    .child(external_link_btn(
                        "oss-notice-btn",
                        &t!("settings.about.notice_btn"),
                        NOTICES_URL,
                        glass,
                    )),
            )
            .into_any_element()
    }

    fn render_about_hero_card(
        &self,
        active_release_info: Option<&UpdateReleaseInfo>,
        has_actionable_update: bool,
        is_checking: bool,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_check = Rc::clone(&self.runtime);
        let check_btn = if has_actionable_update && !is_checking {
            secondary_pill(
                "about-check-update-btn",
                t!("settings.about.recheck_btn").to_string(),
                27.0,
                false,
                glass,
                cx.listener(move |_, _, _, cx| {
                    rt_check.check_updates_manual();
                    cx.notify();
                }),
            )
        } else {
            primary_cta_pill(
                "about-check-update-btn",
                if is_checking {
                    t!("settings.ocr.connecting_btn").to_string()
                } else {
                    t!("settings.about.check_now").to_string()
                },
                27.0,
                is_checking,
                glass,
                cx.listener(move |_, _, _, cx| {
                    rt_check.check_updates_manual();
                    cx.notify();
                }),
            )
        };

        div()
            .w_full()
            .rounded(px(16.0))
            .bg(glass.card_bg)
            .border(px(0.75))
            .border_color(glass.hairline_border)
            .px(px(15.0))
            .py(px(13.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(13.0))
                    .min_w_0()
                    .flex_1()
                    .child(brand_app_icon(48.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.5))
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(16.0))
                                            .line_height(px(22.0))
                                            .font_weight(ui_weight_bold())
                                            .text_color(glass.text_strong)
                                            .child("ClipboardX"),
                                    )
                                    .child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(2.5))
                                            .rounded_full()
                                            .bg(glass.accent_soft_bg)
                                            .font_family(mono_font_family())
                                            .text_size(px(10.0))
                                            .line_height(px(14.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if has_actionable_update {
                                                glass.text_muted
                                            } else {
                                                glass.accent_text
                                            })
                                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                                    )
                                    .when_some(active_release_info, |row, info| {
                                        row.child(
                                            div()
                                                .text_size(px(10.0))
                                                .line_height(px(14.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(glass.status_green_text)
                                                .child("→"),
                                        )
                                        .child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(2.0))
                                                .rounded_full()
                                                .bg(glass.status_green_bg)
                                                .border(px(0.75))
                                                .border_color(glass.status_green_border)
                                                .font_family(mono_font_family())
                                                .text_size(px(10.0))
                                                .line_height(px(13.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(glass.status_green_text)
                                                .child(format!("v{}", info.version)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(t!("settings.about.tagline").to_string()),
                            ),
                    ),
            )
            .child(check_btn)
            .into_any_element()
    }

    fn render_update_detail_card(
        &self,
        info: UpdateReleaseInfo,
        banner: UpdateBannerSpec,
        is_downloading: bool,
        is_ready: bool,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let published_date = info.published_date().to_owned();
        let release_url = info.release_url.clone();
        let note_items = info.note_items();
        let rt_ignore = Rc::clone(&self.runtime);
        let rt_dl = Rc::clone(&self.runtime);
        let rt_apply = Rc::clone(&self.runtime);
        let on_close_later = Rc::clone(&self.on_close);
        let ignore_ver = info.version.clone();
        let dl_info = info;

        soft_group(10.0, 13.0, 8.0, glass)
            .child(
                div()
                    .w_full()
                    .rounded_full()
                    .bg(banner.bg)
                    .border(px(0.75))
                    .border_color(banner.border)
                    .px(px(12.0))
                    .py(px(7.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .size(px(7.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(banner.dot_fg),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(banner.text_fg)
                                    .truncate()
                                    .child(banner.text),
                            ),
                    )
                    .when(!published_date.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .font_family(mono_font_family())
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .text_color(glass.text_muted)
                                .child(published_date),
                        )
                    }),
            )
            .child(render_changelog_well(note_items, glass))
            .child(
                div()
                    .w_full()
                    .pt(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("about-open-release-url")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_muted)
                            .hover(|s| s.text_color(glass.text_strong))
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
                            })
                            .on_click(move |_, _, _| {
                                if !was_blind_drag_consumed() {
                                    let _ = open_external_url(&release_url);
                                }
                            })
                            .child(t!("settings.about.view_github_release").to_string())
                            .child(app_icon(AppIcon::External, 9.5, glass.text_muted)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .when(!is_downloading, |row| {
                                row.child(secondary_pill(
                                    "about-update-secondary-btn",
                                    if is_ready {
                                        t!("settings.about.restart_later").to_string()
                                    } else {
                                        t!("settings.about.ignore_version").to_string()
                                    },
                                    26.0,
                                    false,
                                    glass,
                                    cx.listener(move |_, _, win, cx| {
                                        if is_ready {
                                            on_close_later(win, cx);
                                        } else {
                                            rt_ignore.ignore_update_version(&ignore_ver);
                                            cx.notify();
                                        }
                                    }),
                                ))
                            })
                            .child(primary_cta_pill(
                                "about-update-primary-btn",
                                if is_downloading {
                                    t!("settings.ocr.connecting_btn").to_string()
                                } else if is_ready {
                                    t!("settings.about.restart_install").to_string()
                                } else {
                                    t!("settings.about.download_btn").to_string()
                                },
                                26.0,
                                is_downloading,
                                glass,
                                cx.listener(move |_, _, _, cx| {
                                    if is_ready {
                                        if let Ok(outcome) = rt_apply.apply_staged_update()
                                            && outcome.should_exit_current_process()
                                        {
                                            cx.quit();
                                        }
                                    } else {
                                        rt_dl.download_update_async(dl_info.clone());
                                    }
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_update_channel_group(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_upd = Rc::clone(&self.runtime);
        let rt_chan = Rc::clone(&self.runtime);
        let chan_idx = usize::from(cfg.update_channel == UpdateChannel::Beta);

        let channel_row = div()
            .w_full()
            .px(px(13.0))
            .py(px(9.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_body)
                            .child(t!("settings.about.channel_short").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .truncate()
                            .child(t!("settings.about.channel_short_sub").to_string()),
                    ),
            )
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "chan",
                    slot_widths: &CHANNEL_SLOT_WIDTHS,
                    track_height: 23.0,
                    pad_x: 2.0,
                    pad_y: 1.5,
                    slot_gap: 2.0,
                    font_px: 10.0,
                    monospace: true,
                    active_index: Some(chan_idx),
                },
                vec![
                    (
                        "Stable".to_owned(),
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_chan);
                            move |_, _, _, cx| {
                                rt.update_config(|c| c.update_channel = UpdateChannel::Stable);
                                cx.notify();
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        "Beta".to_owned(),
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_chan.update_config(|c| c.update_channel = UpdateChannel::Beta);
                            cx.notify();
                        })) as SegmentClickHandler,
                    ),
                ],
                &self.update_channel_pill_spring,
                glass,
            ))
            .into_any_element();

        divided_card(
            vec![
                channel_row,
                clean_toggle_row(
                    "toggle-bg-update",
                    &t!("settings.about.bg_update_short"),
                    &t!("settings.about.bg_update_short_sub"),
                    cfg.background_auto_update,
                    self.toggle_motion("toggle-bg-update", cfg.background_auto_update),
                    glass,
                    cx.listener(move |this, _, _, cx| {
                        let updated = rt_upd.update_config(|c| {
                            c.background_auto_update = !c.background_auto_update;
                        });
                        this.trigger_toggle_motion(
                            "toggle-bg-update",
                            updated.background_auto_update,
                        );
                        cx.notify();
                    }),
                ),
            ],
            glass,
        )
    }
}

fn resolve_update_banner(
    update_state: &UpdateStatus,
    env_warning: Option<String>,
    palette: &ThemePalette,
    glass: &GlassTokens,
) -> UpdateBannerSpec {
    match update_state {
        UpdateStatus::Available(info) => UpdateBannerSpec {
            bg: glass.status_green_bg,
            border: glass.status_green_border,
            dot_fg: glass.status_green_dot,
            text_fg: glass.status_green_text,
            text: t!("settings.about.available_msg", version = info.version).to_string(),
            trailing_badge: None,
            is_green_healthy: false,
        },
        UpdateStatus::ReadyToRestart { info, .. } => UpdateBannerSpec {
            bg: glass.accent_soft_bg,
            border: glass.accent_soft_border,
            dot_fg: glass.accent_primary,
            text_fg: glass.accent_text,
            text: t!("settings.about.ready_msg", version = info.version).to_string(),
            trailing_badge: None,
            is_green_healthy: false,
        },
        UpdateStatus::AppliedPendingRelaunch(_) => UpdateBannerSpec {
            bg: glass.status_green_bg,
            border: glass.status_green_border,
            dot_fg: glass.status_green_dot,
            text_fg: glass.status_green_text,
            text: t!("settings.about.restarted_msg").to_string(),
            trailing_badge: None,
            is_green_healthy: true,
        },
        UpdateStatus::UpToDate => UpdateBannerSpec {
            bg: glass.status_green_bg,
            border: glass.status_green_border,
            dot_fg: glass.status_green_dot,
            text_fg: glass.status_green_text,
            text: format!(
                "{} · {}",
                t!(
                    "settings.about.up_to_date",
                    version = env!("CARGO_PKG_VERSION")
                ),
                t!("settings.about.idle_title")
            ),
            trailing_badge: Some(t!("settings.about.up_to_date_badge").to_string()),
            is_green_healthy: true,
        },
        UpdateStatus::Checking => UpdateBannerSpec {
            bg: glass.accent_soft_bg,
            border: glass.accent_soft_border,
            dot_fg: glass.accent_primary,
            text_fg: glass.accent_text,
            text: t!("settings.about.checking").to_string(),
            trailing_badge: None,
            is_green_healthy: false,
        },
        UpdateStatus::Downloading(_) => UpdateBannerSpec {
            bg: glass.accent_soft_bg,
            border: glass.accent_soft_border,
            dot_fg: glass.accent_primary,
            text_fg: glass.accent_text,
            text: t!("settings.about.downloading").to_string(),
            trailing_badge: None,
            is_green_healthy: false,
        },
        UpdateStatus::Error(msg) => UpdateBannerSpec {
            bg: with_alpha(palette.accent_red, if glass.is_dark { 0.16 } else { 0.10 }),
            border: with_alpha(palette.accent_red, 0.25),
            dot_fg: glass.danger_text,
            text_fg: glass.danger_text,
            text: msg.clone(),
            trailing_badge: None,
            is_green_healthy: false,
        },
        UpdateStatus::Idle => match env_warning {
            Some(warn) => UpdateBannerSpec {
                bg: palette.accent_amber_soft,
                border: with_alpha(palette.accent_amber, 0.28),
                dot_fg: palette.accent_amber,
                text_fg: palette.accent_amber,
                text: warn,
                trailing_badge: None,
                is_green_healthy: false,
            },
            None => UpdateBannerSpec {
                bg: glass.status_green_bg,
                border: glass.status_green_border,
                dot_fg: glass.status_green_dot,
                text_fg: glass.status_green_text,
                text: format!(
                    "{} · {}",
                    t!(
                        "settings.about.up_to_date",
                        version = env!("CARGO_PKG_VERSION")
                    ),
                    t!("settings.about.idle_title")
                ),
                trailing_badge: Some(t!("settings.about.up_to_date_badge").to_string()),
                is_green_healthy: true,
            },
        },
    }
}

fn render_single_dot_status_strip(banner: UpdateBannerSpec, glass: &GlassTokens) -> AnyElement {
    if banner.is_green_healthy {
        return status_green_capsule(banner.text, banner.trailing_badge, glass);
    }

    div()
        .w_full()
        .min_h(px(36.0))
        .rounded_full()
        .bg(banner.bg)
        .border(px(0.75))
        .border_color(banner.border)
        .pl(px(13.0))
        .pr(px(12.0))
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .size(px(7.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(banner.dot_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(ui_weight_bold())
                        .text_color(banner.text_fg)
                        .truncate()
                        .child(banner.text),
                ),
        )
        .into_any_element()
}

fn render_changelog_well(note_items: Vec<String>, glass: &GlassTokens) -> AnyElement {
    div()
        .id("about-changelog-well")
        .w_full()
        .max_h(px(146.0))
        .overflow_y_scroll()
        .rounded(px(12.0))
        .bg(glass.card_bg_tinted)
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .px(px(11.0))
        .py(px(9.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .font_weight(ui_weight_bold())
                .text_color(glass.text_secondary)
                .child(t!("settings.about.whats_new").to_string()),
        )
        .children(if note_items.is_empty() {
            vec![
                div()
                    .text_size(px(10.0))
                    .line_height(px(15.0))
                    .text_color(glass.text_secondary)
                    .child(t!("settings.about.no_notes_fallback").to_string())
                    .into_any_element(),
            ]
        } else {
            note_items
                .into_iter()
                .map(|line| {
                    let split = split_changelog_item(&line);
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .child(
                            div().pt(px(5.0)).flex_shrink_0().child(
                                div()
                                    .size(px(4.5))
                                    .rounded_full()
                                    .bg(glass.status_green_dot),
                            ),
                        )
                        .child(match split {
                            Some((head, body)) => div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .line_height(px(14.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(glass.text_strong)
                                        .child(head),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .line_height(px(14.5))
                                        .text_color(glass.text_secondary)
                                        .child(body),
                                )
                                .into_any_element(),
                            None => div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.0))
                                .line_height(px(15.0))
                                .text_color(glass.text_secondary)
                                .child(line)
                                .into_any_element(),
                        })
                        .into_any_element()
                })
                .collect()
        })
        .into_any_element()
}

fn split_changelog_item(line: &str) -> Option<(String, String)> {
    line.split_once('：')
        .map(|(h, d)| (format!("{h}："), d.trim().to_owned()))
        .or_else(|| {
            line.split_once(": ")
                .map(|(h, d)| (format!("{h}: "), d.trim().to_owned()))
        })
        .filter(|(_, body)| !body.is_empty())
}

fn external_link_btn(
    id: &'static str,
    label: &str,
    url: &'static str,
    glass: &GlassTokens,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .h(px(34.0))
        .rounded_full()
        .bg(glass.close_btn_bg)
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .hover(|s| s.bg(glass.close_btn_hover_bg))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_size(px(10.5))
        .line_height(px(14.0))
        .font_weight(ui_weight_bold())
        .text_color(glass.text_body)
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |_, _, _| {
            if !was_blind_drag_consumed() {
                let _ = open_external_url(url);
            }
        })
        .child(div().min_w_0().truncate().child(label.to_owned()))
        .child(app_icon(AppIcon::External, 10.0, glass.text_muted))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changelog_splitter_parses_zh_and_en_prefixes_and_skips_empty_body() {
        assert_eq!(
            split_changelog_item("快捷键：支持全局自定义"),
            Some(("快捷键：".to_owned(), "支持全局自定义".to_owned()))
        );
        assert_eq!(
            split_changelog_item("Hotkeys: custom global bindings"),
            Some(("Hotkeys: ".to_owned(), "custom global bindings".to_owned()))
        );
        assert_eq!(split_changelog_item("无冒号纯文本条目"), None);
        assert_eq!(split_changelog_item("仅标题：   "), None);
    }
}
