//! Full-island immersive Markdown release notes reader and compact About summary card renderer
//! backed by [`super::release_notes_md`].

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use cbx_model::{AppConfig, LayoutSpec, Locale};
use cbx_ui_primitives::{
    AppIcon, ThemePalette, app_icon, inter_font_family, reset_blind_drag_click_guard,
    settings_close_button, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, HighlightStyle, Hsla, MouseButton,
    StyledText, Window, div, px,
};

use crate::platform_bridge::ui_weight_bold;
use cbx_runtime::runtime::UpdateStatus;

use super::SettingsView;
use super::about::REPO_URL;
pub(super) use super::release_notes_md::parse_release_notes;
use super::release_notes_md::{
    InlineSpanKind, ParsedReleaseNotes, ReleaseBulletKind, ReleaseNoteItem, ReleaseNotesSection,
    ReleaseSectionTone, clamp_markdown_preview, parse_inline_markdown,
};
use super::shared::{SettingsTypography, bento_subcard, card_action_btn, spx, tone_badge};

const SUMMARY_MAX_ITEMS: usize = 4;
const SUMMARY_QUOTE_MAX_CHARS: usize = 112;
const SUMMARY_ITEM_MAX_CHARS: usize = 96;

impl SettingsView {
    /// Renders the full-island immersive Markdown release notes sheet inside `SettingsView::render`.
    pub(super) fn render_full_island_release_notes(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();
        let update_state = self.runtime.update_status();
        let info_opt = update_state.release_info().cloned();

        let (target_ver, date_str, release_url, parsed) = match &info_opt {
            Some(info) => (
                info.version.clone(),
                info.published_date().to_owned(),
                if info.release_url.trim().is_empty() {
                    REPO_URL.to_owned()
                } else {
                    info.release_url.clone()
                },
                parse_release_notes(&info.notes, cfg.portable.locale),
            ),
            None => (
                env!("CARGO_PKG_VERSION").to_owned(),
                String::new(),
                REPO_URL.to_owned(),
                ParsedReleaseNotes {
                    summary_quote: None,
                    sections: vec![ReleaseNotesSection {
                        title: cbx_runtime::t!("settings.about.whats_new").into_owned(),
                        tone: ReleaseSectionTone::FeatureBlue,
                        items: vec![ReleaseNoteItem {
                            indent_level: 0,
                            bullet: ReleaseBulletKind::Bullet,
                            text: cbx_runtime::t!("settings.about.no_notes_fallback").into_owned(),
                        }],
                    }],
                },
            ),
        };

        let header_sub = if date_str.is_empty() {
            format!("v{} → v{target_ver}", env!("CARGO_PKG_VERSION"))
        } else {
            format!(
                "v{} → v{target_ver} · {date_str}",
                env!("CARGO_PKG_VERSION")
            )
        };

        let header = self.render_release_notes_header(&target_ver, header_sub, s, palette, cx);
        let markdown_body =
            render_release_notes_markdown_body(parsed, cfg.portable.locale, s, palette);
        let system_open = Arc::clone(&self.runtime.platform.system);
        let left_actions = self.render_release_notes_left_actions(bold, s, palette, cx);

        let bottom_bar = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(s, 8.0)))
            .child(left_actions)
            .child(card_action_btn(
                "about-full-notes-github-release-btn",
                "GitHub Release ↗",
                28.0,
                11.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.bg_subcard,
                palette.accent_blue_ink,
                FontWeight::MEDIUM,
                false,
                false,
                s,
                move |_, _, _| {
                    let _ = system_open.open_external_url(&release_url);
                },
            ))
            .into_any_element();

        div()
            .id("settings-release-notes-island")
            .debug_selector(|| "settings-release-notes-island".to_owned())
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded(px(spx(s, LayoutSpec::RIGHT_SURFACE_RADIUS)))
            .bg(palette.bg_surface)
            .py(px(spx(s, 13.0)))
            .px(px(spx(s, 16.0)))
            .flex()
            .flex_col()
            .gap(px(spx(s, 10.0)))
            .overflow_hidden()
            .child(header)
            .child(markdown_body)
            .child(bottom_bar)
            .into_any_element()
    }

    /// Renders the island header with collapse button, version title/subtitle, and close button.
    fn render_release_notes_header(
        &self,
        target_ver: &str,
        header_sub: String,
        s: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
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
                    .gap(px(spx(s, 8.0)))
                    .child(
                        div()
                            .id("about-collapse-release-notes-btn")
                            .cursor_pointer()
                            .size(px(spx(s, LayoutSpec::SETTINGS_CLOSE_BTN_SIZE)))
                            .rounded(px(spx(s, LayoutSpec::SETTINGS_CLOSE_BTN_RADIUS)))
                            .bg(palette.bg_subcard)
                            .hover(|st| st.bg(palette.bg_control_secondary))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    this.release_notes_expanded = false;
                                    cx.notify();
                                }
                            }))
                            .child(app_icon(
                                AppIcon::ArrowLeft,
                                spx(s, 12.0),
                                palette.text_secondary,
                            )),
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
                                    .text_size(px(spx(s, SettingsTypography::PAGE_TITLE_PX)))
                                    .line_height(px(spx(s, SettingsTypography::PAGE_TITLE_LH)))
                                    .font_weight(SettingsTypography::PAGE_TITLE_WEIGHT)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(format!(
                                        "v{target_ver} {}",
                                        cbx_runtime::t!("settings.about.release_notes_title")
                                    )),
                            )
                            .child(
                                div()
                                    .font_family(inter_font_family())
                                    .text_size(px(spx(s, SettingsTypography::CARD_SUBTITLE_PX)))
                                    .line_height(px(spx(s, SettingsTypography::CARD_SUBTITLE_LH)))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(palette.text_tertiary)
                                    .truncate()
                                    .child(header_sub),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .child(tone_badge(
                        cbx_runtime::t!("settings.about.verified_sig_badge").into_owned(),
                        palette.accent_green_soft,
                        palette.accent_green_ink,
                        SettingsTypography::BADGE_PX,
                        FontWeight::MEDIUM,
                        s,
                    ))
                    .child(settings_close_button(
                        "settings-release-notes-close-btn",
                        s,
                        true,
                        palette,
                        cx.listener(|this, _, window, cx| {
                            this.close_settings(window, cx);
                        }),
                    )),
            )
            .into_any_element()
    }

    /// Renders the bottom-bar update actions (download/apply/later/ignore) or a back button.
    fn render_release_notes_left_actions(
        &self,
        bold: FontWeight,
        s: f32,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let update_state = self.runtime.update_status();
        let is_downloading = matches!(update_state, UpdateStatus::Downloading(_));
        let is_ready = matches!(update_state, UpdateStatus::ReadyToRestart { .. });
        let info_opt = update_state.release_info().cloned();
        let rt_apply = Rc::clone(&self.runtime);
        let rt_dl = Rc::clone(&self.runtime);
        let rt_ignore = Rc::clone(&self.runtime);

        if let Some(info) = info_opt {
            let update_strategy = self.runtime.self_update_strategy();
            let is_external_manual = matches!(
                update_strategy,
                cbx_model::SelfUpdateStrategy::ExternalManual
            );
            let primary_label = super::shared::update_primary_action_label(
                update_strategy,
                is_downloading,
                is_ready,
            );
            let ignore_ver = info.version.clone();

            div()
                .flex()
                .items_center()
                .gap(px(spx(s, 6.0)))
                .child(card_action_btn(
                    "about-full-notes-primary-btn",
                    &primary_label,
                    28.0,
                    13.0,
                    SettingsTypography::CONTROL_LABEL_PX,
                    palette.accent_blue,
                    palette.accent_on_primary,
                    bold,
                    is_downloading,
                    false,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        if is_external_manual {
                            let _ = rt_dl.open_external_release_page(&info.release_url);
                        } else if is_ready {
                            match rt_apply.apply_staged_update_and_handoff() {
                                Ok(true) => cx.quit(),
                                Ok(false) => {
                                    this.show_feedback_toast(
                                        cbx_runtime::t!(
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
                                        cbx_runtime::t!(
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
                            rt_dl.download_update_async(info.clone());
                        }
                        cx.notify();
                    }),
                ))
                .when(!is_downloading, |row| {
                    row.child(card_action_btn(
                        "about-full-notes-later-btn",
                        &cbx_runtime::t!("settings.about.restart_later"),
                        28.0,
                        10.0,
                        SettingsTypography::CONTROL_LABEL_PX,
                        palette.bg_subcard,
                        palette.text_secondary,
                        FontWeight::MEDIUM,
                        false,
                        false,
                        s,
                        cx.listener(|this, _, win, cx| {
                            this.close_settings(win, cx);
                        }),
                    ))
                    .child(card_action_btn(
                        "about-full-notes-ignore-btn",
                        &cbx_runtime::t!("settings.about.ignore_version"),
                        28.0,
                        10.0,
                        SettingsTypography::CONTROL_LABEL_PX,
                        palette.bg_subcard,
                        palette.text_tertiary,
                        FontWeight::MEDIUM,
                        false,
                        false,
                        s,
                        cx.listener(move |this, _, _, cx| {
                            rt_ignore.ignore_update_version(&ignore_ver);
                            this.release_notes_expanded = false;
                            cx.notify();
                        }),
                    ))
                })
                .into_any_element()
        } else {
            card_action_btn(
                "about-full-notes-back-btn",
                &cbx_runtime::t!("settings.about.back_to_about"),
                28.0,
                13.0,
                SettingsTypography::CONTROL_LABEL_PX,
                palette.bg_subcard,
                palette.text_secondary,
                FontWeight::MEDIUM,
                false,
                false,
                s,
                cx.listener(|this, _, _, cx| {
                    this.release_notes_expanded = false;
                    cx.notify();
                }),
            )
        }
    }
}

/// Renders the scrollable Markdown body with an optional quote callout and section cards.
fn render_release_notes_markdown_body(
    parsed: ParsedReleaseNotes,
    locale: Locale,
    s: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let mut body_stack = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(spx(s, 8.0)))
        .pr(px(spx(s, 2.0)));

    if let Some(quote) = parsed.summary_quote {
        body_stack = body_stack.child(render_quote_callout_card(&quote, s, palette));
    }

    for section in parsed.sections {
        body_stack = body_stack.child(render_full_notes_section_card(section, locale, s, palette));
    }

    div()
        .id("about-full-release-notes-scroll")
        .debug_selector(|| "about-full-release-notes-scroll".to_owned())
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .child(body_stack)
        .into_any_element()
}

/// Renders the compact structured Markdown changelog summary inside the About update card.
pub(super) fn render_summary_changelog_well(
    parsed: &ParsedReleaseNotes,
    locale: Locale,
    ui_scale: f32,
    palette: &ThemePalette,
    on_expand: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let s = ui_scale;
    let total_bullets = parsed.total_items();
    let mut rendered_count = 0usize;
    let mut rows: Vec<AnyElement> = Vec::new();

    if let Some(quote) = parsed.summary_quote.as_deref() {
        let brief = clamp_markdown_preview(quote, SUMMARY_QUOTE_MAX_CHARS);
        rows.push(
            div()
                .w_full()
                .rounded(px(spx(s, 7.0)))
                .bg(palette.bg_subcard)
                .py(px(spx(s, 6.5)))
                .px(px(spx(s, 9.0)))
                .flex()
                .items_stretch()
                .gap(px(spx(s, 7.0)))
                .child(
                    div()
                        .w(px(spx(s, 2.5)))
                        .rounded(px(999.0))
                        .bg(palette.accent_blue)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(spx(s, SettingsTypography::CARD_SUBTITLE_PX)))
                        .line_height(px(spx(s, 15.0)))
                        .text_color(palette.text_secondary)
                        .child(render_inline_markdown(&brief, false, palette)),
                )
                .into_any_element(),
        );
    }

    for sec in &parsed.sections {
        if rendered_count >= SUMMARY_MAX_ITEMS || sec.items.is_empty() {
            break;
        }
        let (_, heading_fg) = section_tone_colors(sec.tone, palette);
        rows.push(
            div()
                .w_full()
                .pt(px(spx(s, if rows.is_empty() { 0.0 } else { 2.0 })))
                .flex()
                .items_center()
                .gap(px(spx(s, 5.5)))
                .child(
                    div()
                        .size(px(spx(s, 5.5)))
                        .rounded_full()
                        .bg(heading_fg)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(spx(s, SettingsTypography::CONTROL_LABEL_PX)))
                        .line_height(px(spx(s, SettingsTypography::CONTROL_LABEL_LH)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(heading_fg)
                        .truncate()
                        .child(sec.title.clone()),
                )
                .into_any_element(),
        );

        for item in &sec.items {
            if rendered_count >= SUMMARY_MAX_ITEMS {
                break;
            }
            rendered_count += 1;
            let brief = clamp_markdown_preview(&item.text, SUMMARY_ITEM_MAX_CHARS);
            rows.push(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(spx(s, 6.0)))
                    .child(
                        div()
                            .w(px(spx(s, 8.0)))
                            .pt(px(spx(s, 6.0)))
                            .flex()
                            .justify_center()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .size(px(spx(s, 3.5)))
                                    .rounded_full()
                                    .bg(palette.text_tertiary),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(spx(s, SettingsTypography::CARD_SUBTITLE_PX)))
                            .line_height(px(spx(s, 15.5)))
                            .text_color(palette.text_secondary)
                            .child(render_inline_markdown(&brief, true, palette)),
                    )
                    .into_any_element(),
            );
        }
    }

    if total_bullets > rendered_count {
        let remaining = total_bullets - rendered_count;
        let more_hint = match locale {
            Locale::ZhCn => format!("查看其余 {remaining} 项完整更新详情 →"),
            Locale::EnUs => format!("Read {remaining} more items in full release notes →"),
        };
        rows.push(
            div()
                .id("about-summary-expand-more-link")
                .debug_selector(|| "about-summary-expand-more-link".to_owned())
                .cursor_pointer()
                .w_full()
                .pt(px(spx(s, 2.0)))
                .rounded(px(spx(s, 6.0)))
                .hover(|st| st.opacity(0.82))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(move |ev, win, cx| {
                    if !was_blind_drag_consumed() {
                        on_expand(ev, win, cx);
                    }
                })
                .text_size(px(spx(s, SettingsTypography::CONTROL_LABEL_PX)))
                .line_height(px(spx(s, SettingsTypography::CONTROL_LABEL_LH)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_blue_ink)
                .truncate()
                .child(more_hint)
                .into_any_element(),
        );
    }

    div()
        .id("about-release-notes-summary-well")
        .debug_selector(|| "about-release-notes-summary-well".to_owned())
        .w_full()
        .rounded(px(spx(s, 9.0)))
        .bg(palette.bg_surface)
        .py(px(spx(s, 9.5)))
        .px(px(spx(s, 11.5)))
        .flex()
        .flex_col()
        .gap(px(spx(s, 5.5)))
        .children(rows)
        .into_any_element()
}

fn render_quote_callout_card(quote: &str, ui_scale: f32, palette: &ThemePalette) -> AnyElement {
    let s = ui_scale;
    bento_subcard(
        10.0,
        13.0,
        0.0,
        LayoutSpec::SETTINGS_CARD_RADIUS,
        s,
        palette,
    )
    .id("release-notes-summary-quote")
    .debug_selector(|| "release-notes-summary-quote".to_owned())
    .child(
        div()
            .w_full()
            .flex()
            .items_stretch()
            .gap(px(spx(s, 9.0)))
            .child(
                div()
                    .w(px(spx(s, 3.0)))
                    .rounded(px(999.0))
                    .bg(palette.accent_blue)
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(spx(s, 11.0)))
                    .line_height(px(spx(s, 17.5)))
                    .font_weight(FontWeight::NORMAL)
                    .text_color(palette.text_secondary)
                    .child(render_inline_markdown(quote, false, palette)),
            ),
    )
    .into_any_element()
}

fn render_full_notes_section_card(
    section: ReleaseNotesSection,
    locale: Locale,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let s = ui_scale;
    let (pill_bg, pill_fg) = section_tone_colors(section.tone, palette);
    let item_count = section.items.len();
    let count_label = match locale {
        Locale::ZhCn => format!("{item_count} 项"),
        Locale::EnUs => {
            if item_count == 1 {
                "1 item".to_owned()
            } else {
                format!("{item_count} items")
            }
        }
    };

    let header = div()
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
                    div()
                        .rounded(px(spx(s, 6.0)))
                        .bg(pill_bg)
                        .py(px(spx(s, 3.0)))
                        .px(px(spx(s, 8.5)))
                        .text_size(px(spx(s, SettingsTypography::CONTROL_LABEL_PX)))
                        .line_height(px(spx(s, SettingsTypography::CONTROL_LABEL_LH)))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pill_fg)
                        .child(section.title),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .font_family(inter_font_family())
                .text_size(px(spx(s, SettingsTypography::HINT_PX)))
                .line_height(px(spx(s, SettingsTypography::HINT_LH)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_tertiary)
                .child(count_label),
        );

    let items_list = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(spx(s, 6.5)))
        .children(
            section
                .items
                .into_iter()
                .map(|item| render_full_note_item_row(item, pill_fg, s, palette)),
        );

    bento_subcard(
        11.0,
        13.0,
        8.0,
        LayoutSpec::SETTINGS_CARD_RADIUS,
        s,
        palette,
    )
    .child(header)
    .child(items_list)
    .into_any_element()
}

fn render_full_note_item_row(
    item: ReleaseNoteItem,
    accent: Hsla,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let s = ui_scale;
    let is_nested = item.indent_level > 0;
    let indent_px = if is_nested { spx(s, 14.0) } else { 0.0 };

    let marker: AnyElement = match item.bullet {
        ReleaseBulletKind::Bullet => {
            let dot = if is_nested {
                div()
                    .size(px(spx(s, 4.5)))
                    .rounded_full()
                    .border_1()
                    .border_color(palette.text_tertiary)
            } else {
                div().size(px(spx(s, 4.5))).rounded_full().bg(accent)
            };
            div()
                .w(px(spx(s, 11.0)))
                .pt(px(spx(s, 7.0)))
                .flex()
                .justify_center()
                .flex_shrink_0()
                .child(dot)
                .into_any_element()
        }
        ReleaseBulletKind::Ordered(num) => div()
            .min_w(px(spx(s, 15.0)))
            .flex_shrink_0()
            .font_family(inter_font_family())
            .text_size(px(spx(s, SettingsTypography::CONTROL_LABEL_PX)))
            .line_height(px(spx(s, 18.5)))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(accent)
            .child(format!("{num}."))
            .into_any_element(),
    };

    div()
        .w_full()
        .pl(px(indent_px))
        .flex()
        .items_start()
        .gap(px(spx(s, 6.5)))
        .child(marker)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(spx(s, SettingsTypography::CARD_TITLE_PX)))
                .line_height(px(spx(s, 18.5)))
                .font_weight(FontWeight::NORMAL)
                .text_color(palette.text_secondary)
                .child(render_inline_markdown(&item.text, !is_nested, palette)),
        )
        .into_any_element()
}

fn render_inline_markdown(raw: &str, auto_lead_in: bool, palette: &ThemePalette) -> AnyElement {
    let parsed = parse_inline_markdown(raw, auto_lead_in);
    if parsed.spans.is_empty() {
        return StyledText::new(parsed.plain).into_any_element();
    }
    let highlights: Vec<(Range<usize>, HighlightStyle)> = parsed
        .spans
        .into_iter()
        .map(|(range, kind)| {
            let style = match kind {
                InlineSpanKind::Bold | InlineSpanKind::LeadIn => HighlightStyle {
                    color: Some(palette.text_primary),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
                InlineSpanKind::Code => HighlightStyle {
                    color: Some(palette.accent_blue_ink),
                    background_color: Some(palette.bg_control_secondary),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
                InlineSpanKind::Link => HighlightStyle {
                    color: Some(palette.accent_blue_ink),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
                InlineSpanKind::IssueRef => HighlightStyle {
                    color: Some(palette.accent_purple),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
            };
            (range, style)
        })
        .collect();
    StyledText::new(parsed.plain)
        .with_highlights(highlights)
        .into_any_element()
}

fn section_tone_colors(tone: ReleaseSectionTone, palette: &ThemePalette) -> (Hsla, Hsla) {
    match tone {
        ReleaseSectionTone::FeatureBlue => (palette.accent_blue_soft, palette.accent_blue_ink),
        ReleaseSectionTone::PerfGreen => (palette.accent_green_soft, palette.accent_green_ink),
        ReleaseSectionTone::FixPurple => (palette.accent_purple_soft, palette.accent_purple),
        ReleaseSectionTone::NeutralSlate => (palette.bg_control_secondary, palette.text_secondary),
    }
}

#[cfg(test)]
mod headless_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use cbx_model::{Locale, SettingsTab, UpdateReleaseInfo};
    use gpui_kit::{AppContext, Modifiers, TestAppContext, VisualTestContext, px, size};

    use crate::headless_ui_tests::{click_debug_selector, redraw_headless};
    use crate::shell::AppWorkspaceView;
    use cbx_runtime::runtime::UpdateStatus;
    use cbx_runtime::test_support::{
        IsolatedTestDir, acquire_headless_ui_test_lock, build_test_runtime,
    };

    #[gpui_kit::test]
    fn headless_release_notes_summary_and_full_island_render_structured_markdown(
        cx: &mut TestAppContext,
    ) {
        let _serial_guard = acquire_headless_ui_test_lock();
        let dir = IsolatedTestDir::new("release_notes_markdown");
        let Some(runtime) = build_test_runtime(&dir) else {
            return;
        };
        let prior_clip = runtime.platform.read_clipboard_snapshot().ok().flatten();
        runtime.update_config(|c| {
            c.portable.smooth_collapse_animation = false;
            c.portable.locale = Locale::ZhCn;
        });
        runtime.test_set_update_status(UpdateStatus::Available(UpdateReleaseInfo {
            version: "0.8.17".to_owned(),
            published_at: "2026-12-18T00:00:00Z".to_owned(),
            release_url: "https://github.com/GXSZone/ClipboardX/releases/tag/v0.8.17".to_owned(),
            notes: "\
> 全面升级更新日志结构化 Markdown 富文本排版与 `SettingsTypography` 统一规范。

### ✨ 新功能与体验升级
- **支持 `Argon2id` 行内代码高亮**：参见 [发布说明](https://github.com/GXSZone/ClipboardX) 与 #168
- **唤窗默认复位顶部**：解决翻页后重新唤出找不到最新内容的问题
- **单栏分组筛选弹窗**：工具箱与快捷键语义完全统一
- **Bento 卡片层次重构**：同步设置页彻底对齐项目视觉规范
- **全岛滚动卡片流**：支持二级子项与有序列表

---

### ✨ Structured Release Notes (English)
> Upgrades in-app changelog rendering with `StyledText` spans and Bento cards.

- **Inline `Argon2id` Highlighting**: Clean typography for #168.
"
            .to_owned(),
            download_url: "https://github.com/GXSZone/ClipboardX/releases/download/v0.8.17/app.zip"
                .to_owned(),
            sha256_hex: "a".repeat(64),
            signature_hex: "b".repeat(128),
        }));

        cx.update(gpui_kit::init);
        let ws_slot: Rc<RefCell<Option<gpui_kit::Entity<AppWorkspaceView>>>> =
            Rc::new(RefCell::new(None));
        let ws_capture = Rc::clone(&ws_slot);
        let rt = Rc::clone(&runtime);
        let handle = cx.open_window(size(px(860.0), px(620.0)), move |window, cx| {
            let view = cx.new(|cx| AppWorkspaceView::new_standalone(rt, window, cx));
            *ws_capture.borrow_mut() = Some(view.clone());
            cbx_ui_primitives::BorderlessWindowRoot::new(view, window, cx)
        });
        let Some(workspace) = ws_slot.borrow_mut().take() else {
            return;
        };
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        vcx.update(|window, cx| {
            workspace.update(cx, |ws, cx| {
                ws.open_settings(Some(SettingsTab::AboutUpdates), window, cx);
            });
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();

        assert!(
            vcx.debug_bounds("about-release-notes-summary-well")
                .is_some(),
            "About page must render structured release notes summary well"
        );
        assert!(
            vcx.debug_bounds("about-summary-expand-more-link").is_some(),
            "summary well with >4 items must expose clickable expand-more footer link"
        );

        click_debug_selector(
            &mut vcx,
            "about-summary-expand-more-link",
            Modifiers::none(),
        );
        redraw_headless(&mut vcx);

        assert!(
            vcx.debug_bounds("settings-release-notes-island").is_some(),
            "clicking expand link must open full-island release notes reader"
        );
        assert!(
            vcx.debug_bounds("release-notes-summary-quote").is_some(),
            "full-island release notes reader must render the blockquote callout card"
        );
        assert!(
            vcx.debug_bounds("about-full-release-notes-scroll")
                .is_some(),
            "full-island release notes reader must render scrollable section cards"
        );

        if let Some(prev) = prior_clip {
            let _ = runtime.platform.write_clipboard(&prev);
        }
        runtime.shutdown_gracefully();
        runtime.engine.shutdown();
    }
}
