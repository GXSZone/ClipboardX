//! About ClipboardX, release changelog viewer, signed self-update verification,
//! release channel switcher, and open-source project links.

use std::rc::Rc;
use std::sync::Arc;

use cbx_model::{
    AppConfig, CapabilityDegradeReason, CapabilityState, UpdateChannel, UpdateReleaseInfo,
};
use cbx_platform::SystemBackend;
use cbx_ui_primitives::{
    AppIcon, ThemePalette, app_icon, brand_app_icon, mono_font_family, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, FontWeight, Window, div, px};

use crate::platform_bridge::ui_weight_bold;
use crate::runtime::UpdateStatus;

use super::SettingsView;
use super::shared::{clean_toggle_row, section_header, soft_group};

const REPO_URL: &str = "https://github.com/GXSZone/ClipboardX";
const ISSUES_URL: &str = "https://github.com/GXSZone/ClipboardX/issues";
const NOTICES_URL: &str = "https://github.com/GXSZone/ClipboardX/blob/main/LICENSE-MIT";

struct UpdateBannerSpec {
    bg: gpui_kit::Hsla,
    dot_fg: gpui_kit::Hsla,
    text: String,
}

impl SettingsView {
    /// Renders About Open Source and signed update verification settings.
    pub(super) fn render_about_updates(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let caps = &self.cached_capabilities;
        let update_state = self.runtime.update_status();
        let update_strategy = self.cached_update_strategy;

        let watch_state = caps.clipboard_watch_state();
        let paste_state = caps.auto_paste_state();
        let env_warning = match watch_state {
            CapabilityState::Unsupported { reason } => {
                Some(crate::i18n::translate(reason.locale_key()).into_owned())
            }
            CapabilityState::Degraded { reason }
                if reason == CapabilityDegradeReason::RequiresClipboardAccessPermission =>
            {
                Some(crate::i18n::translate(reason.locale_key()).into_owned())
            }
            CapabilityState::Supported | CapabilityState::Degraded { .. } => match paste_state {
                CapabilityState::Unsupported { reason } => {
                    Some(crate::i18n::translate(reason.locale_key()).into_owned())
                }
                CapabilityState::Degraded { reason } => {
                    Some(crate::i18n::translate(reason.locale_key()).into_owned())
                }
                CapabilityState::Supported => match watch_state {
                    CapabilityState::Degraded { reason } => {
                        Some(crate::i18n::translate(reason.locale_key()).into_owned())
                    }
                    CapabilityState::Supported | CapabilityState::Unsupported { .. } => {
                        (!update_strategy.supports_in_app_update())
                            .then(|| crate::t!("settings.about.readonly_install_hint").into_owned())
                    }
                },
            },
        };

        let active_release_info = update_state.release_info().cloned();
        let has_actionable_update = update_state.has_actionable_update();
        let banner = resolve_update_banner(&update_state, env_warning, palette);
        let is_checking = matches!(update_state, UpdateStatus::Checking);
        let is_downloading = matches!(update_state, UpdateStatus::Downloading(_));
        let is_ready = matches!(update_state, UpdateStatus::ReadyToRestart { .. });

        let update_section = match active_release_info.clone() {
            Some(info) => {
                self.render_update_detail_card(info, banner, is_downloading, is_ready, palette, cx)
            }
            None => render_single_dot_status_strip(banner),
        };

        let system = &self.runtime.platform.system;

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_about_hero_card(
                active_release_info.as_ref(),
                has_actionable_update,
                is_checking,
                palette,
                cx,
            ))
            .child(update_section)
            .child(self.render_update_channel_group(cfg, palette, cx))
            .child(section_header(
                &format!(
                    "{} · {}",
                    crate::t!("settings.about.oss_title"),
                    caps.display_label()
                ),
                Some(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_purple)
                        .child("MIT / Apache-2.0")
                        .into_any_element(),
                ),
                palette,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .child(external_link_btn(
                        "oss-repo-btn",
                        &crate::t!("settings.about.repo_btn"),
                        REPO_URL,
                        Arc::clone(system),
                        palette,
                    ))
                    .child(external_link_btn(
                        "oss-issue-btn",
                        &crate::t!("settings.about.issue_btn"),
                        ISSUES_URL,
                        Arc::clone(system),
                        palette,
                    ))
                    .child(external_link_btn(
                        "oss-notice-btn",
                        &crate::t!("settings.about.notice_btn"),
                        NOTICES_URL,
                        Arc::clone(system),
                        palette,
                    )),
            )
            .into_any_element()
    }

    fn render_about_hero_card(
        &self,
        active_release_info: Option<&UpdateReleaseInfo>,
        has_actionable_update: bool,
        is_checking: bool,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_check = Rc::clone(&self.runtime);

        div()
            .w_full()
            .rounded(px(11.0))
            .bg(palette.bg_window)
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(11.0))
                    .min_w_0()
                    .flex_1()
                    .child(brand_app_icon(36.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .line_height(px(18.0))
                                            .font_weight(ui_weight_bold())
                                            .text_color(palette.text_primary)
                                            .child("ClipboardX"),
                                    )
                                    .child(
                                        div()
                                            .font_family(mono_font_family())
                                            .text_size(px(10.5))
                                            .line_height(px(14.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if has_actionable_update {
                                                palette.text_muted
                                            } else {
                                                palette.accent_blue
                                            })
                                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                                    )
                                    .when_some(active_release_info, |row, info| {
                                        row.child(
                                            div()
                                                .text_size(px(10.0))
                                                .line_height(px(14.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(palette.accent_green)
                                                .child("→"),
                                        )
                                        .child(
                                            div()
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(5.0))
                                                .bg(palette.accent_green_soft)
                                                .font_family(mono_font_family())
                                                .text_size(px(10.0))
                                                .line_height(px(13.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(palette.accent_green)
                                                .child(format!("v{}", info.version)),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(crate::t!("settings.about.tagline").into_owned()),
                            ),
                    ),
            )
            .child(
                div()
                    .id("about-check-update-btn")
                    .when(!is_checking, |el| el.cursor_pointer())
                    .flex_shrink_0()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(7.0))
                    .bg(if is_checking {
                        palette.bg_selected
                    } else if has_actionable_update {
                        palette.bg_elevated
                    } else {
                        palette.accent_blue
                    })
                    .hover(|s| {
                        if has_actionable_update && !is_checking {
                            s.bg(palette.bg_hover)
                        } else {
                            s
                        }
                    })
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_checking {
                        palette.accent_blue
                    } else if has_actionable_update {
                        palette.text_secondary
                    } else {
                        palette.accent_on_primary
                    })
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if !is_checking && !was_blind_drag_consumed() {
                            rt_check.check_updates_manual();
                            cx.notify();
                        }
                    }))
                    .child(if is_checking {
                        crate::t!("settings.ocr.connecting_btn").into_owned()
                    } else if has_actionable_update {
                        crate::t!("settings.about.recheck_btn").into_owned()
                    } else {
                        crate::t!("settings.about.check_now").into_owned()
                    }),
            )
            .into_any_element()
    }

    fn render_update_detail_card(
        &self,
        info: UpdateReleaseInfo,
        banner: UpdateBannerSpec,
        is_downloading: bool,
        is_ready: bool,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let published_date = info.published_date().to_owned();
        let release_url = info.release_url.clone();
        let note_items = info.note_items();
        let rt_ignore = Rc::clone(&self.runtime);
        let rt_dl = Rc::clone(&self.runtime);
        let rt_apply = Rc::clone(&self.runtime);
        let system_open = Arc::clone(&self.runtime.platform.system);
        let on_close_later = Rc::clone(&self.on_close);
        let ignore_ver = info.version.clone();
        let dl_info = info;

        div()
            .w_full()
            .rounded(px(9.0))
            .bg(palette.bg_window)
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .rounded(px(7.0))
                    .bg(banner.bg)
                    .px(px(10.0))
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
                            .gap(px(6.0))
                            .child(
                                div()
                                    .size(px(6.0))
                                    .flex_shrink_0()
                                    .rounded(px(999.0))
                                    .bg(banner.dot_fg),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(banner.dot_fg)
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
                                .text_color(palette.text_muted)
                                .child(published_date),
                        )
                    }),
            )
            .child(render_changelog_well(note_items, palette))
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
                            .text_color(palette.text_muted)
                            .hover(|s| s.text_color(palette.text_primary))
                            .on_click(move |_, _, _| {
                                if !was_blind_drag_consumed() {
                                    let _ = system_open.open_external_url(&release_url);
                                }
                            })
                            .child(crate::t!("settings.about.view_github_release").into_owned())
                            .child(app_icon(AppIcon::External, 9.5, palette.text_muted)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(!is_downloading, |row| {
                                row.child(
                                    div()
                                        .id("about-update-secondary-btn")
                                        .cursor_pointer()
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(6.0))
                                        .bg(palette.bg_elevated)
                                        .hover(|s| s.bg(palette.bg_hover))
                                        .text_size(px(10.5))
                                        .line_height(px(14.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_secondary)
                                        .on_click(cx.listener(move |_, _, win, cx| {
                                            if !was_blind_drag_consumed() {
                                                if is_ready {
                                                    on_close_later(win, cx);
                                                } else {
                                                    rt_ignore.ignore_update_version(&ignore_ver);
                                                    cx.notify();
                                                }
                                            }
                                        }))
                                        .child(if is_ready {
                                            crate::t!("settings.about.restart_later").into_owned()
                                        } else {
                                            crate::t!("settings.about.ignore_version").into_owned()
                                        }),
                                )
                            })
                            .child(
                                div()
                                    .id("about-update-primary-btn")
                                    .when(!is_downloading, |el| el.cursor_pointer())
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(6.0))
                                    .bg(if is_downloading {
                                        palette.bg_selected
                                    } else if is_ready {
                                        palette.accent_blue
                                    } else {
                                        palette.accent_green
                                    })
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_downloading {
                                        palette.accent_blue
                                    } else {
                                        palette.accent_on_primary
                                    })
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        if !is_downloading && !was_blind_drag_consumed() {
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
                                        }
                                    }))
                                    .child(if is_downloading {
                                        crate::t!("settings.ocr.connecting_btn").into_owned()
                                    } else if is_ready {
                                        crate::t!("settings.about.restart_install").into_owned()
                                    } else {
                                        crate::t!("settings.about.download_btn").into_owned()
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_update_channel_group(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_upd = Rc::clone(&self.runtime);
        let rt_chan = Rc::clone(&self.runtime);

        soft_group(10.0, 14.0, 10.0, palette)
            .child(
                div()
                    .w_full()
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
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(crate::t!("settings.about.channel").into_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(14.0))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(crate::t!("settings.about.channel_sub").into_owned()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(116.0))
                            .flex_shrink_0()
                            .rounded(px(8.0))
                            .bg(palette.bg_surface)
                            .p(px(3.0))
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .child(channel_pill(
                                "chan-stable",
                                "Stable",
                                cfg.update_channel == UpdateChannel::Stable,
                                palette,
                                cx.listener({
                                    let rt = Rc::clone(&rt_chan);
                                    move |_, _, _, cx| {
                                        rt.update_config(|c| {
                                            c.update_channel = UpdateChannel::Stable
                                        });
                                        cx.notify();
                                    }
                                }),
                            ))
                            .child(channel_pill(
                                "chan-beta",
                                "Beta",
                                cfg.update_channel == UpdateChannel::Beta,
                                palette,
                                cx.listener(move |_, _, _, cx| {
                                    rt_chan
                                        .update_config(|c| c.update_channel = UpdateChannel::Beta);
                                    cx.notify();
                                }),
                            )),
                    ),
            )
            .child(clean_toggle_row(
                "toggle-bg-update",
                &crate::t!("settings.about.bg_update"),
                "关闭后进入 100% 纯断网离线模式",
                cfg.background_auto_update,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_upd.update_config(|c| c.background_auto_update = !c.background_auto_update);
                    cx.notify();
                }),
            ))
            .into_any_element()
    }
}

fn resolve_update_banner(
    update_state: &UpdateStatus,
    env_warning: Option<String>,
    palette: &ThemePalette,
) -> UpdateBannerSpec {
    let (bg, dot_fg, text) = match update_state {
        UpdateStatus::Available(info) => (
            palette.accent_green_soft,
            palette.accent_green,
            crate::t!("settings.about.available_msg", version = info.version).into_owned(),
        ),
        UpdateStatus::ReadyToRestart { info, .. } => (
            palette.accent_blue_soft,
            palette.accent_blue,
            crate::t!("settings.about.ready_msg", version = info.version).into_owned(),
        ),
        UpdateStatus::AppliedPendingRelaunch(_) => (
            palette.accent_green_soft,
            palette.accent_green,
            crate::t!("settings.about.restarted_msg").into_owned(),
        ),
        UpdateStatus::UpToDate => (
            palette.accent_green_soft,
            palette.accent_green,
            crate::t!(
                "settings.about.up_to_date",
                version = env!("CARGO_PKG_VERSION")
            )
            .into_owned(),
        ),
        UpdateStatus::Checking => (
            palette.bg_window,
            palette.accent_blue,
            crate::t!("settings.about.checking").into_owned(),
        ),
        UpdateStatus::Downloading(_) => (
            palette.accent_blue_soft,
            palette.accent_blue,
            crate::t!("settings.about.downloading").into_owned(),
        ),
        UpdateStatus::Error(msg) => (palette.bg_window, palette.accent_red, msg.clone()),
        UpdateStatus::Idle => (
            palette.accent_green_soft,
            palette.accent_green,
            env_warning.unwrap_or_else(|| crate::t!("settings.about.idle_title").into_owned()),
        ),
    };
    UpdateBannerSpec { bg, dot_fg, text }
}

fn render_single_dot_status_strip(banner: UpdateBannerSpec) -> AnyElement {
    div()
        .w_full()
        .rounded(px(9.0))
        .bg(banner.bg)
        .px(px(12.0))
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
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .size(px(6.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(banner.dot_fg),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(banner.dot_fg)
                        .child(banner.text),
                ),
        )
        .into_any_element()
}

fn render_changelog_well(note_items: Vec<String>, palette: &ThemePalette) -> AnyElement {
    div()
        .id("about-changelog-well")
        .w_full()
        .max_h(px(146.0))
        .overflow_y_scroll()
        .rounded(px(8.0))
        .bg(palette.bg_code)
        .px(px(10.0))
        .py(px(9.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_secondary)
                .child(crate::t!("settings.about.whats_new").into_owned()),
        )
        .children(if note_items.is_empty() {
            vec![
                div()
                    .text_size(px(10.0))
                    .line_height(px(15.0))
                    .text_color(palette.text_secondary)
                    .child(crate::t!("settings.about.no_notes_fallback").into_owned())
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
                                    .size(px(4.0))
                                    .rounded(px(999.0))
                                    .bg(palette.accent_green),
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
                                        .text_color(palette.text_primary)
                                        .child(head),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .line_height(px(14.5))
                                        .text_color(palette.text_secondary)
                                        .child(body),
                                )
                                .into_any_element(),
                            None => div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.0))
                                .line_height(px(15.0))
                                .text_color(palette.text_secondary)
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

fn channel_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(if active {
            palette.bg_selected
        } else {
            gpui_kit::transparent_black()
        })
        .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
        .flex()
        .items_center()
        .justify_center()
        .font_family(mono_font_family())
        .text_size(px(10.0))
        .line_height(px(13.0))
        .font_weight(if active {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            palette.accent_blue
        } else {
            palette.text_secondary
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label)
        .into_any_element()
}

fn external_link_btn(
    id: &'static str,
    label: &str,
    url: &'static str,
    system: Arc<dyn SystemBackend>,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .h(px(28.0))
        .rounded(px(8.0))
        .bg(palette.bg_window)
        .hover(|s| s.bg(palette.bg_hover))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_size(px(10.5))
        .line_height(px(14.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .on_click(move |_, _, _| {
            if !was_blind_drag_consumed() {
                let _ = system.open_external_url(url);
            }
        })
        .child(div().min_w_0().truncate().child(label.to_owned()))
        .child(app_icon(AppIcon::External, 10.0, palette.text_muted))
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
