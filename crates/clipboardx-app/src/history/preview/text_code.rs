use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use clipboardx_core::parsers::{
    SyntaxTokenKind, format_unix_timestamp_with_offset, parse_url_parts,
};
use clipboardx_model::{ClipItem, ClipKind, LayoutSpec, SmartSubtype};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Entity, FontWeight, HighlightStyle, Image, ImageSource, ObjectFit, SharedString,
    StyledText, div, img, px,
};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon, render_selectable_text_box};
use crate::theme::glass::with_alpha;
use crate::theme::{GlassTokens, ThemePalette, mono_font_family, ui_font_family, ui_weight_bold};

use super::{
    PreparedPreview, PreviewCallbacks, PreviewRenderProps, SnippetCopyAction, StringAction, spx,
};

pub(crate) fn line_number_gutter_width(max_line: usize) -> f32 {
    if max_line >= 10_000 {
        38.0
    } else if max_line >= 1_000 {
        31.0
    } else if max_line >= 100 {
        24.0
    } else {
        18.0
    }
}

/// Renders the decoded JWT Liquid Glass preview: status pills, soft-purple `HEADER` card (`r=12`),
/// white `PAYLOAD` card (`r=12`), and subtle glass `SIGNATURE` section (`r=12`).
pub(super) fn render_jwt_main(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    glass: &GlassTokens,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    let Some(decoded) = prep.jwt_parts.as_ref() else {
        return div().into_any_element();
    };
    let copy_payload = decoded.payload.clone();
    let cb = Rc::clone(on_copy_snippet);
    let json_copied = copied_badge == Some("jwt-copy-json");

    let status_pill = match decoded.is_expired {
        Some(false) => div()
            .px(px(8.0))
            .py(px(2.5))
            .rounded_full()
            .bg(glass.status_green_bg)
            .border_1()
            .border_color(glass.status_green_border)
            .text_size(px(9.5))
            .line_height(px(13.0))
            .font_weight(ui_weight_bold())
            .text_color(glass.status_green_text)
            .child(t!("preview.jwt_valid").to_string()),
        Some(true) => div()
            .px(px(8.0))
            .py(px(2.5))
            .rounded_full()
            .bg(with_alpha(palette.accent_red, 0.12))
            .border_1()
            .border_color(with_alpha(palette.accent_red, 0.25))
            .text_size(px(9.5))
            .line_height(px(13.0))
            .font_weight(ui_weight_bold())
            .text_color(palette.accent_red)
            .child(t!("preview.jwt_expired").to_string()),
        None => div()
            .px(px(8.0))
            .py(px(2.5))
            .rounded_full()
            .bg(glass.recessed_track_bg)
            .text_size(px(9.5))
            .line_height(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(glass.text_secondary)
            .child("JWT Claims"),
    };

    let header_compact = prep.jwt_header_compact.clone();
    let header_hl = tokens_to_highlights(&prep.jwt_header_tokens, palette);
    let payload_vis = prep.jwt_payload_vis.clone();
    let payload_hl = tokens_to_highlights(&prep.jwt_payload_tokens, palette);

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(2.5))
                                .rounded_full()
                                .bg(palette.accent_amber_soft)
                                .font_family(mono_font_family())
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.accent_amber)
                                .child(format!("JWT · {}", decoded.alg)),
                        )
                        .child(status_pill),
                )
                .child(
                    div()
                        .id("jwt-copy-json")
                        .cursor_pointer()
                        .px(px(9.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if json_copied {
                            glass.status_green_bg
                        } else {
                            glass.recessed_track_bg
                        })
                        .hover(|s| {
                            if json_copied {
                                s
                            } else {
                                s.bg(glass.row_hover_bg)
                            }
                        })
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(if json_copied {
                            glass.status_green_text
                        } else {
                            glass.text_secondary
                        })
                        .on_click(move |_, _, cx| {
                            cb(
                                SharedString::from("jwt-copy-json"),
                                copy_payload.clone(),
                                cx,
                            )
                        })
                        .child(if json_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            t!("preview.copy_json").to_string()
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .rounded(px(12.0))
                .bg(with_alpha(palette.accent_purple, 0.09))
                .border_1()
                .border_color(with_alpha(palette.accent_purple, 0.16))
                .px(px(12.0))
                .py(px(8.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.accent_purple)
                        .child("HEADER"),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.5))
                        .text_color(glass.text_body)
                        .truncate()
                        .child(StyledText::new(header_compact).with_highlights(header_hl)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .rounded(px(12.0))
                .bg(glass.card_bg)
                .border_1()
                .border_color(glass.hairline_border)
                .px(px(12.0))
                .py(px(9.0))
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(3.5))
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(glass.accent_primary)
                        .child("PAYLOAD"),
                )
                .child(
                    div()
                        .id("jwt-payload-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(15.0))
                        .text_color(glass.text_body)
                        .child(StyledText::new(payload_vis).with_highlights(payload_hl)),
                ),
        )
        .child(
            div()
                .w_full()
                .rounded(px(12.0))
                .bg(glass.card_bg_subtle)
                .border_1()
                .border_color(glass.hairline_border)
                .px(px(12.0))
                .py(px(7.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(glass.text_muted)
                        .child("SIGNATURE"),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .text_color(glass.text_secondary)
                        .truncate()
                        .child(decoded.signature.clone()),
                ),
        )
        .into_any_element()
}

fn extract_url_path(raw_url: &str) -> String {
    let after_scheme = raw_url.split_once("://").map_or(raw_url, |(_, rest)| rest);
    let without_query = after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(after_scheme);
    match without_query.find('/') {
        Some(slash_idx) => without_query[slash_idx..].to_owned(),
        None => String::new(),
    }
}

pub(super) fn render_url_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    glass: &GlassTokens,
    on_copy_snippet: &SnippetCopyAction,
    _on_open_url: &StringAction,
) -> AnyElement {
    let raw_url = item.full_text.trim().to_owned();
    let url_path = extract_url_path(&raw_url);
    let parsed = prep
        .url_parts
        .clone()
        .unwrap_or_else(|| parse_url_parts(&raw_url));

    let mut kv_table = div()
        .w_full()
        .flex_shrink_0()
        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
        .bg(glass.card_bg)
        .border_1()
        .border_color(glass.hairline_border)
        .overflow_hidden()
        .p(px(3.0))
        .flex()
        .flex_col();

    let mut row_count = 0usize;
    let host_copied = copied_badge == Some("url-kv-host");
    let host_cb = Rc::clone(on_copy_snippet);
    let host_val = parsed.host.clone();
    kv_table = kv_table.child(
        div()
            .id("url-kv-host")
            .cursor_pointer()
            .w_full()
            .h(px(29.0))
            .rounded(px(8.0))
            .bg(if host_copied {
                glass.status_green_bg
            } else {
                gpui_kit::transparent_black()
            })
            .hover(|s| {
                if host_copied {
                    s
                } else {
                    s.bg(glass.row_hover_bg)
                }
            })
            .px(px(9.0))
            .on_click(move |_, _, cx| {
                host_cb(SharedString::from("url-kv-host"), host_val.clone(), cx)
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .font_family(mono_font_family())
                    .text_size(px(10.0))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(glass.text_muted)
                    .child("Host"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono_font_family())
                    .text_size(px(10.5))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if host_copied {
                        glass.status_green_text
                    } else {
                        glass.text_body
                    })
                    .truncate()
                    .text_right()
                    .child(if host_copied {
                        format!("{} ✓", t!("preview.copied"))
                    } else {
                        parsed.host.clone()
                    }),
            ),
    );
    row_count += 1;

    if !url_path.is_empty() && url_path != "/" {
        let path_copied = copied_badge == Some("url-kv-path");
        let path_cb = Rc::clone(on_copy_snippet);
        let path_val = url_path.clone();
        kv_table = kv_table
            .child(div().w_full().h(px(1.0)).bg(glass.divider))
            .child(
                div()
                    .id("url-kv-path")
                    .cursor_pointer()
                    .w_full()
                    .h(px(29.0))
                    .rounded(px(8.0))
                    .bg(if path_copied {
                        glass.status_green_bg
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| {
                        if path_copied {
                            s
                        } else {
                            s.bg(glass.row_hover_bg)
                        }
                    })
                    .px(px(9.0))
                    .on_click(move |_, _, cx| {
                        path_cb(SharedString::from("url-kv-path"), path_val.clone(), cx)
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .font_family(mono_font_family())
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(glass.text_muted)
                            .child("Path"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(mono_font_family())
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if path_copied {
                                glass.status_green_text
                            } else {
                                glass.text_body
                            })
                            .truncate()
                            .text_right()
                            .child(if path_copied {
                                format!("{} ✓", t!("preview.copied"))
                            } else {
                                url_path
                            }),
                    ),
            );
        row_count += 1;
    }

    for (idx, (k, v)) in parsed.params.iter().enumerate() {
        let cb = Rc::clone(on_copy_snippet);
        let v_copy = v.clone();
        let row_key = SharedString::from(format!("url-param-{idx}"));
        let row_key_click = row_key.clone();
        let show_copied = copied_badge == Some(row_key.as_ref());
        let is_tracking = k.starts_with("utm_")
            || matches!(
                k.to_ascii_lowercase().as_str(),
                "fbclid" | "gclid" | "spm" | "ref" | "igshid"
            );
        if row_count > 0 {
            kv_table = kv_table.child(div().w_full().h(px(1.0)).bg(glass.divider));
        }
        kv_table = kv_table.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .h(px(29.0))
                .rounded(px(8.0))
                .flex_shrink_0()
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
                .px(px(9.0))
                .on_click(move |_, _, cx| cb(row_key_click.clone(), v_copy.clone(), cx))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.0))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if is_tracking {
                            palette.accent_amber
                        } else {
                            glass.text_muted
                        })
                        .child(k.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if show_copied {
                            glass.status_green_text
                        } else if is_tracking {
                            palette.accent_amber
                        } else {
                            glass.text_body
                        })
                        .truncate()
                        .text_right()
                        .child(if show_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            v.clone()
                        }),
                ),
        );
        row_count += 1;
    }

    div()
        .id("preview-url-scroll")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(9.0))
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .min_h(px(29.0))
                .rounded_full()
                .bg(with_alpha(glass.accent_primary, 0.08))
                .border_1()
                .border_color(glass.accent_soft_border)
                .px(px(12.0))
                .py(px(6.5))
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(app_icon(AppIcon::Link, 12.0, glass.accent_text))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.accent_text)
                        .truncate()
                        .child(prep.url_truncated.clone()),
                ),
        )
        .when(!parsed.params.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_muted)
                            .child(t!("preview.url_params_title").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .child(
                                t!("search.count_items", count = parsed.params.len()).to_string(),
                            ),
                    ),
            )
        })
        .child(kv_table)
        .into_any_element()
}

pub(super) fn render_timestamp_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    _palette: &ThemePalette,
    glass: &GlassTokens,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    let info = prep.timestamp_formats.clone().unwrap_or_else(|| {
        format_unix_timestamp_with_offset(
            item.full_text.trim(),
            clipboardx_platform::local_utc_offset_seconds(),
        )
    });
    let rows = [
        (t!("preview.local_time").to_string(), info.iso_local),
        ("ISO 8601 (UTC)".to_owned(), info.iso_utc),
        ("Seconds".to_owned(), info.seconds),
        ("Milliseconds".to_owned(), info.millis),
    ];

    let mut table = div()
        .w_full()
        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
        .bg(glass.card_bg)
        .border_1()
        .border_color(glass.hairline_border)
        .overflow_hidden()
        .p(px(3.0))
        .flex()
        .flex_col();

    for (idx, (label, val)) in rows.into_iter().enumerate() {
        let cb = Rc::clone(on_copy_snippet);
        let val_copy = val.clone();
        let row_key = SharedString::from(format!("ts-row-{idx}"));
        let row_key_click = row_key.clone();
        let show_copied = copied_badge == Some(row_key.as_ref());
        if idx > 0 {
            table = table.child(div().w_full().h(px(1.0)).bg(glass.divider));
        }
        table = table.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .h(px(34.0))
                .rounded(px(8.0))
                .flex_shrink_0()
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
                .pr(px(7.0))
                .on_click(move |_, _, cx| cb(row_key_click.clone(), val_copy.clone(), cx))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(glass.text_muted)
                        .child(label),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(11.0))
                                .line_height(px(15.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(glass.text_body)
                                .child(val),
                        )
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(if show_copied {
                                    glass.status_green_bg
                                } else {
                                    glass.recessed_track_bg
                                })
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if show_copied {
                                    glass.status_green_text
                                } else {
                                    glass.text_secondary
                                })
                                .child(if show_copied {
                                    format!("{} ✓", t!("preview.copied"))
                                } else {
                                    t!("preview.copy").to_string()
                                }),
                        ),
                ),
        );
    }

    div()
        .id("preview-ts-scroll")
        .size_full()
        .overflow_y_scroll()
        .child(table)
        .into_any_element()
}

pub(super) fn render_base64_main(
    prep: &PreparedPreview,
    inline_image: Option<Arc<Image>>,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    glass: &GlassTokens,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    if let Some(decoded_img) = inline_image {
        return div()
            .size_full()
            .rounded(px(LayoutSpec::CARD_RADIUS))
            .bg(glass.card_bg_tinted)
            .border_1()
            .border_color(glass.hairline_border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Image(decoded_img))
                            .max_w_full()
                            .max_h(px(184.0))
                            .object_fit(ObjectFit::Contain)
                            .rounded(px(10.0)),
                    ),
            )
            .child(
                div()
                    .px(px(9.0))
                    .py(px(2.5))
                    .rounded_full()
                    .bg(with_alpha(palette.accent_purple, 0.12))
                    .text_size(px(9.5))
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.accent_purple)
                    .child(t!("preview.inline_image").to_string()),
            )
            .into_any_element();
    }

    let decoded_copied = copied_badge == Some("base64-copy-decoded");
    let copy_cb = Rc::clone(on_copy_snippet);
    let full_decoded = prep.base64_decoded_full.clone();

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .when_some(full_decoded, |el, decoded_str| {
            el.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(with_alpha(palette.accent_purple, 0.12))
                            .font_family(mono_font_family())
                            .text_size(px(9.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.accent_purple)
                            .child("UTF-8 DECODED"),
                    )
                    .child(
                        div()
                            .id("base64-copy-decoded")
                            .cursor_pointer()
                            .px(px(9.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(if decoded_copied {
                                glass.status_green_bg
                            } else {
                                glass.recessed_track_bg
                            })
                            .hover(|s| {
                                if decoded_copied {
                                    s
                                } else {
                                    s.bg(glass.row_hover_bg)
                                }
                            })
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(ui_weight_bold())
                            .text_color(if decoded_copied {
                                glass.status_green_text
                            } else {
                                glass.text_secondary
                            })
                            .on_click(move |_, _, cx| {
                                copy_cb(
                                    SharedString::from("base64-copy-decoded"),
                                    decoded_str.clone(),
                                    cx,
                                )
                            })
                            .child(if decoded_copied {
                                format!("{} ✓", t!("preview.copied"))
                            } else {
                                t!("preview.copy_decoded").to_string()
                            }),
                    ),
            )
        })
        .child(
            div()
                .id("base64-decoded-scroll")
                .flex_1()
                .min_h_0()
                .rounded(px(LayoutSpec::CARD_RADIUS))
                .bg(glass.card_bg)
                .border_1()
                .border_color(glass.hairline_border)
                .p(px(11.0))
                .overflow_y_scroll()
                .font_family(mono_font_family())
                .text_size(px(11.0))
                .line_height(px(15.5))
                .text_color(glass.text_body)
                .child(prep.base64_decoded_truncated.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(12.0))
                .bg(glass.card_bg_subtle)
                .border_1()
                .border_color(glass.hairline_border)
                .p(px(9.0))
                .font_family(mono_font_family())
                .text_size(px(10.0))
                .line_height(px(13.5))
                .text_color(glass.text_muted)
                .child(prep.base64_raw_truncated.clone()),
        )
        .into_any_element()
}

pub(super) fn render_code_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    selectable_textarea: Option<&Entity<TextareaState>>,
    ui_scale: f32,
    palette: &ThemePalette,
    glass: &GlassTokens,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let lang = item
        .summary
        .detected_lang
        .as_deref()
        .unwrap_or("code")
        .to_uppercase();
    let is_json = item.summary.subtype == SmartSubtype::Json;
    let visible = prep.code_visible.clone();
    let line_numbers = prep.code_line_numbers.clone();
    let gutter_w = prep.code_gutter_width;
    let highlights = tokens_to_highlights(&prep.code_tokens, palette);
    let badge_text = if is_json {
        "JSON · UTF-8".to_owned()
    } else {
        lang
    };
    let footer_hint = t!(
        "editor.status",
        lines = prep.code_total_lines,
        chars = prep.char_count
    )
    .to_string();

    let code_body = if let Some(textarea) = selectable_textarea {
        let on_copy_sel = Rc::clone(&callbacks.on_copy_snippet);
        div()
            .id("preview-code-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(px(LayoutSpec::CARD_RADIUS))
            .bg(glass.card_bg)
            .border_1()
            .border_color(glass.hairline_border)
            .px(px(10.0))
            .py(px(9.0))
            .overflow_hidden()
            .child(render_selectable_text_box(
                "preview-code-selectable",
                textarea,
                spx(ui_scale, 11.5),
                spx(ui_scale, 16.5),
                mono_font_family(),
                glass.text_body,
                Rc::new(move |sel, cx| {
                    on_copy_sel(SharedString::from("preview-copy-selected"), sel, cx);
                }),
            ))
            .into_any_element()
    } else {
        div()
            .id("preview-code-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(px(LayoutSpec::CARD_RADIUS))
            .bg(glass.card_bg)
            .border_1()
            .border_color(glass.hairline_border)
            .px(px(14.0))
            .py(px(12.0))
            .overflow_y_scroll()
            .flex()
            .items_start()
            .gap(px(12.0))
            .child(
                div()
                    .w(px((gutter_w * ui_scale).round()))
                    .flex_shrink_0()
                    .font_family(mono_font_family())
                    .text_size(px(spx(ui_scale, 10.5)))
                    .line_height(px(spx(ui_scale, 16.5)))
                    .text_color(glass.text_subtle)
                    .text_right()
                    .child(line_numbers),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono_font_family())
                    .text_size(px(spx(ui_scale, 11.5)))
                    .line_height(px(spx(ui_scale, 16.5)))
                    .text_color(glass.text_body)
                    .child(StyledText::new(visible).with_highlights(highlights)),
            )
            .into_any_element()
    };

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(7.0))
        .child(code_body)
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .px(px(2.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded_full()
                        .bg(if is_json {
                            glass.status_green_bg
                        } else {
                            with_alpha(palette.accent_purple, 0.12)
                        })
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if is_json {
                            glass.status_green_text
                        } else {
                            palette.accent_purple
                        })
                        .child(badge_text),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(glass.text_muted)
                        .child(footer_hint),
                ),
        )
        .into_any_element()
}

pub(super) fn render_plain_text_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let glass = props.glass;
    let selectable_textarea = props.selectable_textarea;
    let copied_badge = props.copied_badge;
    let search_query = props.search_query;
    let ui_scale = props.ui_scale;
    let on_copy_snippet = Rc::clone(&callbacks.on_copy_snippet);
    let plain_full = item.full_text.clone();
    let plain_copied = copied_badge == Some("plain-copy-btn");
    let is_rtf = item.summary.kind == ClipKind::RichText;
    let body_text = prep.plain_truncated.clone();
    let highlights = build_query_highlights(&body_text, search_query, palette);

    div()
        .size_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .when(is_rtf, |el| {
            el.child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(glass.accent_soft_bg)
                            .font_family(mono_font_family())
                            .text_size(px(9.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(glass.accent_text)
                            .child("RTF"),
                    )
                    .child(
                        div()
                            .id("plain-copy-btn")
                            .cursor_pointer()
                            .px(px(9.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(if plain_copied {
                                glass.status_green_bg
                            } else {
                                glass.recessed_track_bg
                            })
                            .hover(|s| {
                                if plain_copied {
                                    s
                                } else {
                                    s.bg(glass.row_hover_bg)
                                }
                            })
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if plain_copied {
                                glass.status_green_text
                            } else {
                                glass.text_secondary
                            })
                            .on_click(move |_, _, cx| {
                                on_copy_snippet(
                                    SharedString::from("plain-copy-btn"),
                                    plain_full.clone(),
                                    cx,
                                )
                            })
                            .child(if plain_copied {
                                format!("{} ✓", t!("preview.copied"))
                            } else {
                                t!("footer.paste_plain").to_string()
                            }),
                    ),
            )
        })
        .child(
            if highlights.is_empty()
                && let Some(textarea) = selectable_textarea
            {
                let on_copy_sel = Rc::clone(&callbacks.on_copy_snippet);
                div()
                    .id("preview-plain-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(px(LayoutSpec::CARD_RADIUS))
                    .bg(glass.card_bg)
                    .border_1()
                    .border_color(glass.hairline_border)
                    .px(px(10.0))
                    .py(px(9.0))
                    .overflow_hidden()
                    .child(render_selectable_text_box(
                        "preview-plain-selectable",
                        textarea,
                        spx(ui_scale, 12.0),
                        spx(ui_scale, 18.0),
                        ui_font_family(),
                        glass.text_body,
                        Rc::new(move |sel, cx| {
                            on_copy_sel(SharedString::from("preview-copy-selected"), sel, cx);
                        }),
                    ))
            } else {
                div()
                    .id("preview-plain-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(px(LayoutSpec::CARD_RADIUS))
                    .bg(glass.card_bg)
                    .border_1()
                    .border_color(glass.hairline_border)
                    .px(px(13.0))
                    .py(px(11.0))
                    .overflow_y_scroll()
                    .text_size(px(spx(ui_scale, 12.0)))
                    .line_height(px(spx(ui_scale, 18.0)))
                    .text_color(glass.text_body)
                    .child(if highlights.is_empty() {
                        StyledText::new(body_text).into_any_element()
                    } else {
                        StyledText::new(body_text)
                            .with_highlights(highlights)
                            .into_any_element()
                    })
            },
        )
        .into_any_element()
}

/// Maps search query matches in `text` to amber highlight spans for list titles, snippets, and previews.
pub fn build_query_highlights(
    text: &str,
    query: &str,
    palette: &ThemePalette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let ranges = clipboardx_core::search::highlight_match_ranges(text, query);
    if ranges.is_empty() {
        return Vec::new();
    }
    ranges
        .into_iter()
        .map(|range| {
            (
                range,
                HighlightStyle {
                    color: Some(palette.accent_amber),
                    background_color: Some(palette.accent_amber_soft),
                    font_weight: Some(FontWeight::MEDIUM),
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// Maps precomputed lexical token spans to active theme `HighlightStyle` colors in O(tokens).
pub(crate) fn tokens_to_highlights(
    tokens: &[(Range<usize>, SyntaxTokenKind)],
    palette: &ThemePalette,
) -> Vec<(Range<usize>, HighlightStyle)> {
    tokens
        .iter()
        .map(|(range, kind)| {
            let color = match kind {
                SyntaxTokenKind::Muted => palette.text_muted,
                SyntaxTokenKind::Purple => palette.accent_purple,
                SyntaxTokenKind::Green => palette.accent_green,
                SyntaxTokenKind::Amber => palette.accent_amber,
            };
            (
                range.clone(),
                HighlightStyle {
                    color: Some(color),
                    ..Default::default()
                },
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipboardx_core::parsers::tokenize_syntax;
    use clipboardx_model::ThemeId;

    #[test]
    fn line_number_gutter_scales_with_digit_count() {
        assert_eq!(line_number_gutter_width(42), 18.0);
        assert_eq!(line_number_gutter_width(350), 24.0);
        assert_eq!(line_number_gutter_width(1200), 31.0);
        assert_eq!(line_number_gutter_width(12_000), 38.0);
    }

    #[test]
    fn tokens_to_highlights_maps_core_tokens_with_valid_utf8_boundaries() {
        let palette = ThemePalette::from_theme_id(ThemeId::ZedOneDark);
        let sample = "{\n  \"title\": \"剪贴板\",\n  \"count\": 42,\n  \"ok\": true\n}";
        let ranges = tokens_to_highlights(&tokenize_syntax(sample, true), &palette);
        assert!(!ranges.is_empty());
        let mut prev_end = 0;
        for (range, _) in ranges {
            assert!(range.start >= prev_end);
            assert!(sample.is_char_boundary(range.start));
            assert!(sample.is_char_boundary(range.end));
            prev_end = range.end;
        }
    }
}
