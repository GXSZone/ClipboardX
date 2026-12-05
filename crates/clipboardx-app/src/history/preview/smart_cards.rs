use std::rc::Rc;

use clipboardx_core::parsers::compute_color_formats;
use clipboardx_model::LayoutSpec;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, BoxShadow, FontWeight, SharedString, div, point, px};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon};
use crate::theme::glass::{mix_rgb, with_alpha};
use crate::theme::{
    GlassTokens, ThemePalette, contrasting_fg_for_hex, mono_font_family, parse_hex_str_hsla,
    ui_weight_bold, vertical_gradient,
};

use super::{PreparedPreview, PreviewCallbacks, SnippetCopyAction};

pub(super) fn render_semantic_insights_strip(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    mask_sensitive: bool,
    reveal_sensitive: bool,
    palette: &ThemePalette,
    glass: &GlassTokens,
    callbacks: &PreviewCallbacks,
) -> Option<AnyElement> {
    let semantic = &prep.semantic;
    let has_cron = semantic.cron.is_some();
    let has_tracking_url =
        semantic.cleaned_url.is_some() && !semantic.stripped_tracking_params.is_empty();
    let has_otp = semantic.otp_code.is_some();
    let has_sensitive = semantic.sensitive.is_some();
    if !has_cron && !has_tracking_url && !has_otp && !has_sensitive {
        return None;
    }

    let is_zh = rust_i18n::locale().to_lowercase().starts_with("zh");
    let mut strip = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(6.0));

    if let Some(cron) = semantic.cron.as_ref() {
        let desc = if is_zh { &cron.zh_cn } else { &cron.en_us };
        strip = strip.child(
            div()
                .w_full()
                .rounded(px(12.0))
                .bg(glass.card_bg_subtle)
                .border_1()
                .border_color(glass.hairline_border)
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded_full()
                        .bg(glass.accent_soft_bg)
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.accent_text)
                        .child(t!("preview.semantic_cron").to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .text_color(glass.text_body)
                        .truncate()
                        .child(desc.clone()),
                ),
        );
    }

    if let Some(clean_url) = semantic
        .cleaned_url
        .as_ref()
        .filter(|_| !semantic.stripped_tracking_params.is_empty())
    {
        let clean_copied = copied_badge == Some("semantic-copy-clean-url");
        let on_copy = Rc::clone(&callbacks.on_copy_snippet);
        let url_val = clean_url.clone();
        let count = semantic.stripped_tracking_params.len();
        strip = strip.child(
            div()
                .w_full()
                .rounded(px(12.0))
                .bg(palette.accent_amber_soft)
                .border_1()
                .border_color(with_alpha(palette.accent_amber, 0.25))
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.0))
                        .line_height(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_amber)
                        .truncate()
                        .child(t!("preview.semantic_tracking_stripped", count = count).to_string()),
                )
                .child(
                    div()
                        .id("semantic-copy-clean-url")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(9.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if clean_copied {
                            glass.status_green_bg
                        } else {
                            glass.card_bg
                        })
                        .border_1()
                        .border_color(glass.hairline_border)
                        .hover(|s| {
                            if clean_copied {
                                s
                            } else {
                                s.bg(glass.accent_soft_bg)
                            }
                        })
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(if clean_copied {
                            glass.status_green_text
                        } else {
                            glass.accent_text
                        })
                        .on_click(move |_, _, cx| {
                            on_copy(
                                SharedString::from("semantic-copy-clean-url"),
                                url_val.clone(),
                                cx,
                            );
                        })
                        .child(if clean_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            t!("preview.semantic_clean_url").to_string()
                        }),
                ),
        );
    }

    if let Some(otp) = semantic.otp_code.as_ref() {
        let otp_copied = copied_badge == Some("semantic-copy-otp");
        let on_copy = Rc::clone(&callbacks.on_copy_snippet);
        let otp_val = otp.clone();
        strip = strip.child(
            div()
                .w_full()
                .rounded(px(12.0))
                .bg(glass.card_bg_subtle)
                .border_1()
                .border_color(glass.hairline_border)
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(palette.accent_amber_soft)
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .font_weight(ui_weight_bold())
                                .text_color(palette.accent_amber)
                                .child(t!("preview.semantic_otp_badge").to_string()),
                        )
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(12.0))
                                .line_height(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(glass.text_strong)
                                .child(otp.clone()),
                        ),
                )
                .child(
                    div()
                        .id("semantic-copy-otp")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(9.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if otp_copied {
                            glass.status_green_bg
                        } else {
                            glass.recessed_track_bg
                        })
                        .hover(|s| {
                            if otp_copied {
                                s
                            } else {
                                s.bg(glass.row_hover_bg)
                            }
                        })
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(if otp_copied {
                            glass.status_green_text
                        } else {
                            glass.text_body
                        })
                        .on_click(move |_, _, cx| {
                            on_copy(SharedString::from("semantic-copy-otp"), otp_val.clone(), cx);
                        })
                        .child(if otp_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            t!("preview.semantic_copy_otp").to_string()
                        }),
                ),
        );
    }

    if let Some(sensitive) = semantic.sensitive.as_ref() {
        let on_toggle = Rc::clone(&callbacks.on_toggle_reveal_sensitive);
        strip = strip.child(
            div()
                .w_full()
                .rounded(px(12.0))
                .bg(glass.card_bg_subtle)
                .border_1()
                .border_color(glass.hairline_border)
                .px(px(10.0))
                .py(px(6.0))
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
                                .flex_shrink_0()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(palette.accent_amber_soft)
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .font_weight(ui_weight_bold())
                                .text_color(palette.accent_amber)
                                .child(t!("preview.semantic_sensitive_badge").to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.0))
                                .line_height(px(13.5))
                                .text_color(glass.text_secondary)
                                .truncate()
                                .child(sensitive.label.clone()),
                        ),
                )
                .when(mask_sensitive, |row| {
                    row.child(
                        div()
                            .id("semantic-toggle-reveal")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(9.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(glass.recessed_track_bg)
                            .hover(|s| s.bg(glass.row_hover_bg))
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_secondary)
                            .on_click(move |_, _, cx| on_toggle(cx))
                            .child(if reveal_sensitive {
                                t!("preview.semantic_hide").to_string()
                            } else {
                                t!("preview.semantic_reveal").to_string()
                            }),
                    )
                }),
        );
    }

    Some(strip.into_any_element())
}

pub(super) fn render_masked_sensitive_body(
    sensitive: &clipboardx_model::SensitiveMatch,
    _palette: &ThemePalette,
    glass: &GlassTokens,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let on_toggle = Rc::clone(&callbacks.on_toggle_reveal_sensitive);
    div()
        .size_full()
        .rounded(px(LayoutSpec::CARD_RADIUS))
        .bg(glass.card_bg)
        .border_1()
        .border_color(glass.hairline_border)
        .p(px(16.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(9.0))
                .rounded(px(11.0))
                .bg(glass.card_bg_subtle)
                .border_1()
                .border_color(glass.hairline_border)
                .font_family(mono_font_family())
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(glass.text_strong)
                .text_center()
                .truncate()
                .child(sensitive.masked_preview.clone()),
        )
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(glass.text_muted)
                .text_center()
                .child(t!("preview.semantic_masked_hint").to_string()),
        )
        .child(
            div()
                .id("masked-body-reveal-btn")
                .cursor_pointer()
                .px(px(12.0))
                .py(px(5.0))
                .rounded_full()
                .bg(glass.recessed_track_bg)
                .hover(|s| s.bg(glass.row_hover_bg))
                .text_size(px(10.5))
                .font_weight(ui_weight_bold())
                .text_color(glass.text_strong)
                .on_click(move |_, _, cx| on_toggle(cx))
                .child(t!("preview.semantic_reveal").to_string()),
        )
        .into_any_element()
}

/// Renders the Liquid Glass color swatch hero (`h=54 r=14` gradient swatch) and `r=13`
/// divided white format table (preserving all 4 formats: HEX, RGB, HSL, OKLCH).
pub(super) fn render_color_main(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    glass: &GlassTokens,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    let hex_str = &prep.color_hex;
    let swatch_bg = parse_hex_str_hsla(hex_str).unwrap_or(palette.accent_blue);
    let swatch_fg = contrasting_fg_for_hex(hex_str);
    let swatch_top = mix_rgb(swatch_bg, gpui_kit::white(), 0.12);
    let swatch_bottom = mix_rgb(swatch_bg, gpui_kit::black(), 0.12);
    let info = prep
        .color_formats
        .clone()
        .unwrap_or_else(|| compute_color_formats(hex_str));

    let best_ratio = info.vs_white.max(info.vs_black);
    let wcag_grade = if best_ratio >= 7.0 {
        "WCAG AAA"
    } else if best_ratio >= 4.5 {
        "WCAG AA"
    } else {
        "AA Large"
    };
    let wcag_badge = format!("{wcag_grade} · {:.1}:1", best_ratio);
    let srgb_sub = format!("sRGB {}, {}, {}", info.r, info.g, info.b);

    let rows = [
        ("HEX", info.hex.clone()),
        ("RGB", info.rgb),
        ("HSL", info.hsl),
        ("OKLCH", info.oklch),
    ];

    let mut formats = div()
        .w_full()
        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
        .bg(glass.card_bg)
        .border_1()
        .border_color(glass.hairline_border)
        .overflow_hidden()
        .p(px(3.0))
        .flex()
        .flex_col();

    for (idx, (key, val)) in rows.into_iter().enumerate() {
        let cb = Rc::clone(on_copy_snippet);
        let val_copy = val.clone();
        let row_key = SharedString::from(format!("color-row-{idx}"));
        let row_key_click = row_key.clone();
        let show_copied = copied_badge == Some(row_key.as_ref());
        if idx > 0 {
            formats = formats.child(div().w_full().h(px(1.0)).bg(glass.divider));
        }
        formats = formats.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .h(px(30.0))
                .rounded(px(8.0))
                .bg(if show_copied {
                    glass.status_green_bg
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| {
                    if show_copied {
                        s
                    } else {
                        s.bg(glass.row_hover_bg)
                    }
                })
                .pl(px(9.0))
                .pr(px(8.0))
                .on_click(move |_, _, cx| cb(row_key_click.clone(), val_copy.clone(), cx))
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
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(38.0))
                                .flex_shrink_0()
                                .font_family(mono_font_family())
                                .text_size(px(10.0))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(glass.text_muted)
                                .child(key),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_font_family())
                                .text_size(px(11.0))
                                .line_height(px(15.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_body)
                                .truncate()
                                .child(val),
                        ),
                )
                .child(if show_copied {
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.status_green_text)
                        .child(format!("{} ✓", t!("preview.copied")))
                        .into_any_element()
                } else {
                    app_icon(AppIcon::Copy, 12.0, glass.text_muted)
                }),
        );
    }

    let swatch_shadow = vec![BoxShadow {
        color: with_alpha(swatch_bg, 0.25),
        offset: point(px(0.0), px(6.0)),
        blur_radius: px(14.0),
        spread_radius: px(-3.0),
        inset: false,
    }];

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.text_strong)
                        .child(t!("preview.color_card_title").to_string()),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(glass.status_green_bg)
                        .border_1()
                        .border_color(glass.status_green_border)
                        .font_family(mono_font_family())
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(glass.status_green_text)
                        .child(wcag_badge),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(54.0))
                .rounded(px(LayoutSpec::CARD_RADIUS))
                .bg(vertical_gradient(swatch_top, swatch_bottom))
                .shadow(swatch_shadow)
                .px(px(15.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(17.0))
                        .line_height(px(22.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(swatch_fg)
                        .child(info.hex),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .font_weight(FontWeight::MEDIUM)
                        .opacity(0.88)
                        .text_color(swatch_fg)
                        .child(srgb_sub),
                ),
        )
        .child(formats)
        .into_any_element()
}
