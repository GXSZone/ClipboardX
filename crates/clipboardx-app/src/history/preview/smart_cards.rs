use std::rc::Rc;

use clipboardx_model::RgbHex;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, FontWeight, SharedString, div, px};
use rust_i18n::t;

use crate::theme::{ThemePalette, contrasting_fg_for_hex, mono_font_family, parse_hex_str_hsla};

use super::{PreparedPreview, PreviewCallbacks, SnippetCopyAction};

pub(super) fn render_semantic_insights_strip(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    mask_sensitive: bool,
    reveal_sensitive: bool,
    palette: &ThemePalette,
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
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(9.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(4.0))
                        .bg(palette.accent_blue_soft)
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.accent_blue)
                        .child(t!("preview.semantic_cron").to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .text_color(palette.text_primary)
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
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(9.0))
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
                        .text_color(palette.accent_green)
                        .truncate()
                        .child(t!("preview.semantic_tracking_stripped", count = count).to_string()),
                )
                .child(
                    div()
                        .id("semantic-copy-clean-url")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(5.0))
                        .bg(if clean_copied {
                            palette.accent_green_soft
                        } else {
                            palette.accent_blue_soft
                        })
                        .hover(|s| {
                            if clean_copied {
                                s
                            } else {
                                s.bg(palette.bg_hover)
                            }
                        })
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if clean_copied {
                            palette.accent_green
                        } else {
                            palette.accent_blue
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
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(9.0))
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
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(palette.accent_amber_soft)
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.accent_amber)
                                .child(t!("preview.semantic_otp_badge").to_string()),
                        )
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(12.0))
                                .line_height(px(15.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child(otp.clone()),
                        ),
                )
                .child(
                    div()
                        .id("semantic-copy-otp")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded(px(5.0))
                        .bg(if otp_copied {
                            palette.accent_green_soft
                        } else {
                            palette.bg_elevated
                        })
                        .hover(|s| {
                            if otp_copied {
                                s
                            } else {
                                s.bg(palette.bg_hover)
                            }
                        })
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if otp_copied {
                            palette.accent_green
                        } else {
                            palette.text_primary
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
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(9.0))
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
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded(px(4.0))
                                .bg(palette.accent_amber_soft)
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.accent_amber)
                                .child(t!("preview.semantic_sensitive_badge").to_string()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(10.0))
                                .line_height(px(13.5))
                                .text_color(palette.text_secondary)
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
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded(px(5.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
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
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let on_toggle = Rc::clone(&callbacks.on_toggle_reveal_sensitive);
    div()
        .size_full()
        .rounded(px(9.0))
        .bg(palette.bg_code)
        .p(px(14.0))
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
                .rounded(px(7.0))
                .bg(palette.bg_elevated)
                .font_family(mono_font_family())
                .text_size(px(12.0))
                .line_height(px(16.0))
                .text_color(palette.text_primary)
                .text_center()
                .truncate()
                .child(sensitive.masked_preview.clone()),
        )
        .child(
            div()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(palette.text_muted)
                .text_center()
                .child(t!("preview.semantic_masked_hint").to_string()),
        )
        .child(
            div()
                .id("masked-body-reveal-btn")
                .cursor_pointer()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(palette.bg_elevated)
                .hover(|s| s.bg(palette.bg_hover))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_primary)
                .on_click(move |_, _, cx| on_toggle(cx))
                .child(t!("preview.semantic_reveal").to_string()),
        )
        .into_any_element()
}

/// Renders the color swatch hero block and click-to-copy color format rows.
pub(super) fn render_color_main(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    let hex_str = &prep.color_hex;
    let swatch_bg = parse_hex_str_hsla(hex_str).unwrap_or(palette.accent_blue);
    let swatch_fg = contrasting_fg_for_hex(hex_str);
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
    let wcag_badge = format!("{wcag_grade} {:.2}:1", best_ratio);
    let srgb_sub = format!("sRGB {}, {}, {}", info.r, info.g, info.b);

    let rows = [
        ("HEX", info.hex.clone()),
        ("RGB", info.rgb),
        ("HSL", info.hsl),
        ("OKLCH", info.oklch),
    ];

    let mut formats = div().w_full().flex().flex_col().gap(px(3.0));
    for (idx, (key, val)) in rows.into_iter().enumerate() {
        let cb = Rc::clone(on_copy_snippet);
        let val_copy = val.clone();
        let row_key = SharedString::from(format!("color-row-{idx}"));
        let row_key_click = row_key.clone();
        let is_first = idx == 0;
        let show_copied = copied_badge == Some(row_key.as_ref());
        formats = formats.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .h(px(27.0))
                .rounded(px(7.0))
                .bg(if show_copied {
                    palette.accent_green_soft
                } else if is_first {
                    palette.bg_elevated
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| {
                    if show_copied {
                        s
                    } else {
                        s.bg(palette.bg_elevated)
                    }
                })
                .px(px(10.0))
                .on_click(move |_, _, cx| cb(row_key_click.clone(), val_copy.clone(), cx))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(40.0))
                        .flex_shrink_0()
                        .font_family(mono_font_family())
                        .text_size(px(10.0))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_muted)
                        .child(key),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .text_color(palette.text_primary)
                        .truncate()
                        .child(val),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(if show_copied {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if show_copied {
                            palette.accent_green
                        } else {
                            palette.text_muted
                        })
                        .child(if show_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            t!("preview.copy").to_string()
                        }),
                ),
        );
    }

    let badge_bg = gpui_kit::hsla(swatch_fg.h, swatch_fg.s, swatch_fg.l, 0.2);

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .h(px(86.0))
                .rounded(px(10.0))
                .bg(swatch_bg)
                .px(px(14.0))
                .py(px(12.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded(px(999.0))
                                .bg(badge_bg)
                                .font_family(mono_font_family())
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(swatch_fg)
                                .child(wcag_badge),
                        )
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .opacity(0.85)
                                .text_color(swatch_fg)
                                .child(srgb_sub),
                        ),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(20.0))
                        .line_height(px(24.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(swatch_fg)
                        .child(info.hex),
                ),
        )
        .child(formats)
        .into_any_element()
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorFormats {
    pub hex: String,
    pub rgb: String,
    pub hsl: String,
    pub oklch: String,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub vs_white: f64,
    pub vs_black: f64,
}

pub(crate) fn compute_color_formats(hex: &str) -> ColorFormats {
    let cleaned = hex.trim().strip_prefix('#').unwrap_or("3B82F6");
    let padded = if cleaned.len() >= 6 {
        &cleaned[..6]
    } else {
        "3B82F6"
    };
    let val = u32::from_str_radix(padded, 16).unwrap_or(0x3B82F6);
    let rgb_hex = RgbHex(val);
    let r = rgb_hex.r_u8();
    let g = rgb_hex.g_u8();
    let b = rgb_hex.b_u8();

    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) / 2.0;
    let (h, s) = if (max - min).abs() < 1e-9 {
        (0.0, 0.0)
    } else {
        let d = max - min;
        let s = if l > 0.5 {
            d / (2.0 - max - min)
        } else {
            d / (max + min)
        };
        let mut h = if (max - rf).abs() < 1e-9 {
            (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
        } else if (max - gf).abs() < 1e-9 {
            (bf - rf) / d + 2.0
        } else {
            (rf - gf) / d + 4.0
        };
        h /= 6.0;
        (h * 360.0, s * 100.0)
    };

    // Standard sRGB to OKLab / OKLCH conversion (Bjorn Ottosson matrix).
    let lin = |c: f64| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lr = lin(rf);
    let lg = lin(gf);
    let lb = lin(bf);
    let l_ = (0.4122214708 * lr + 0.5363325363 * lg + 0.0514459929 * lb).cbrt();
    let m_ = (0.2119034982 * lr + 0.6806995451 * lg + 0.1073969566 * lb).cbrt();
    let s_ = (0.0883024619 * lr + 0.2817188376 * lg + 0.6299787005 * lb).cbrt();
    let ok_l = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_;
    let ok_a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_;
    let ok_b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_;
    let ok_c = ok_a.hypot(ok_b);
    let mut ok_h = ok_b.atan2(ok_a).to_degrees();
    if ok_h < 0.0 {
        ok_h += 360.0;
    }

    let rel_lum = 0.2126 * lr + 0.7152 * lg + 0.0722 * lb;
    let vs_white = 1.05 / (rel_lum + 0.05);
    let vs_black = (rel_lum + 0.05) / 0.05;

    ColorFormats {
        hex: format!("#{padded}").to_uppercase(),
        rgb: format!("rgb({r}, {g}, {b})"),
        hsl: format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s, l * 100.0),
        oklch: format!("oklch({:.3} {:.3} {:.1})", ok_l, ok_c, ok_h),
        r,
        g,
        b,
        vs_white,
        vs_black,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_wcag_and_oklch_for_primary_blue() {
        let info = compute_color_formats("#3B82F6");
        assert_eq!(info.hex, "#3B82F6");
        assert_eq!(info.rgb, "rgb(59, 130, 246)");
        assert!(info.oklch.starts_with("oklch(0.62"));
    }
}
