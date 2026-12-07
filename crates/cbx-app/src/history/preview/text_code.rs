//! Text, syntax-highlighted code/JSON, JWT token, URL parameter table, Unix timestamp,
//! and Base64 (UTF-8 / inline data-URI image) preview cards.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use cbx_engine::{
    SyntaxTokenKind, format_unix_timestamp_with_offset, highlight_match_ranges, parse_url_parts,
};
use cbx_model::{ClipItem, ClipKind, SmartSubtype};
use cbx_ui_primitives::{
    SelectableTextSpec, ThemePalette, mono_font_family, render_selectable_text_box, ui_font_family,
};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Entity, FontWeight, HighlightStyle, Image, ImageSource, ObjectFit, SharedString,
    StyledText, div, img, px,
};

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

/// Renders the decoded JWT preview layout: status strip and three sunken code sections.
pub(super) fn render_jwt_main(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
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
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .bg(palette.accent_green_soft)
            .text_size(px(10.0))
            .line_height(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent_green)
            .child(crate::t!("preview.jwt_valid").to_string()),
        Some(true) => div()
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .bg(palette.accent_amber_soft)
            .text_size(px(10.0))
            .line_height(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent_red)
            .child(crate::t!("preview.jwt_expired").to_string()),
        None => div()
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(5.0))
            .bg(palette.bg_elevated)
            .text_size(px(10.0))
            .line_height(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_secondary)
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
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(palette.accent_amber_soft)
                                .font_family(mono_font_family())
                                .text_size(px(10.0))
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
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(5.0))
                        .bg(if json_copied {
                            palette.accent_green_soft
                        } else {
                            palette.bg_elevated
                        })
                        .hover(|s| {
                            if json_copied {
                                s
                            } else {
                                s.bg(palette.bg_hover)
                            }
                        })
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if json_copied {
                            palette.accent_green
                        } else {
                            palette.text_secondary
                        })
                        .on_click(move |_, _, cx| {
                            cb(
                                SharedString::from("jwt-copy-json"),
                                copy_payload.clone(),
                                cx,
                            )
                        })
                        .child(if json_copied {
                            format!("{} ✓", crate::t!("preview.copied"))
                        } else {
                            crate::t!("preview.copy_json").to_string()
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(10.0))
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
                        .text_color(palette.text_muted)
                        .child("HEADER"),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(palette.text_primary)
                        .truncate()
                        .child(StyledText::new(header_compact).with_highlights(header_hl)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(10.0))
                .py(px(7.0))
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_muted)
                        .child("PAYLOAD · 本地离线解码"),
                )
                .child(
                    div()
                        .id("jwt-payload-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(palette.text_primary)
                        .child(StyledText::new(payload_vis).with_highlights(payload_hl)),
                ),
        )
        .child(
            div()
                .w_full()
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .px(px(10.0))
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
                        .text_color(palette.text_muted)
                        .child("SIGNATURE"),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .text_color(palette.text_secondary)
                        .truncate()
                        .child(decoded.signature.clone()),
                ),
        )
        .into_any_element()
}

pub(super) fn render_url_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    on_copy_snippet: &SnippetCopyAction,
    _on_open_url: &StringAction,
) -> AnyElement {
    let raw_url = item.full_text.trim().to_owned();
    let parsed = prep
        .url_parts
        .clone()
        .unwrap_or_else(|| parse_url_parts(&raw_url));
    let mut query_list = div().w_full().flex().flex_col().gap(px(5.0));
    for (idx, (k, v)) in parsed.params.iter().enumerate() {
        let cb = Rc::clone(on_copy_snippet);
        let v_copy = v.clone();
        let row_key = SharedString::from(format!("url-param-{idx}"));
        let row_key_click = row_key.clone();
        let show_copied = copied_badge == Some(row_key.as_ref());
        let is_tracking = cbx_engine::is_tracking_query_key(k);
        query_list = query_list.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .flex_shrink_0()
                .rounded(px(7.0))
                .bg(if show_copied {
                    palette.accent_green_soft
                } else {
                    palette.bg_elevated
                })
                .hover(|s| {
                    if show_copied {
                        s
                    } else {
                        s.bg(palette.bg_hover)
                    }
                })
                .px(px(10.0))
                .py(px(6.0))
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
                        .font_weight(FontWeight::BOLD)
                        .text_color(if is_tracking {
                            palette.accent_amber
                        } else {
                            palette.accent_blue
                        })
                        .child(k.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono_font_family())
                        .text_size(px(10.0))
                        .line_height(px(14.0))
                        .text_color(if show_copied {
                            palette.accent_green
                        } else if is_tracking {
                            palette.text_muted
                        } else {
                            palette.text_primary
                        })
                        .truncate()
                        .text_right()
                        .child(if show_copied {
                            format!("{} ✓", crate::t!("preview.copied"))
                        } else if is_tracking {
                            format!("{v} · 可净化")
                        } else {
                            v.clone()
                        }),
                ),
        );
    }

    div()
        .id("preview-url-scroll")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .rounded(px(9.0))
                .bg(palette.bg_code)
                .px(px(12.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(palette.accent_blue_soft)
                                .font_family(mono_font_family())
                                .text_size(px(9.0))
                                .line_height(px(12.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.accent_blue)
                                .child(parsed.scheme.to_uppercase()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_family(mono_font_family())
                                .text_size(px(12.0))
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(parsed.host),
                        ),
                )
                .child(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(palette.text_secondary)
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
                            .text_color(palette.text_muted)
                            .child(crate::t!("preview.url_params_title").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_muted)
                            .child(format!("{} 项", parsed.params.len())),
                    ),
            )
            .child(query_list)
        })
        .into_any_element()
}

pub(super) fn render_timestamp_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    let info = prep.timestamp_formats.clone().unwrap_or_else(|| {
        let offset = crate::platform_bridge::global_platform_bundle()
            .system
            .local_utc_offset_seconds();
        format_unix_timestamp_with_offset(item.full_text.trim(), offset)
    });
    let rows = [
        (crate::t!("preview.local_time").to_string(), info.iso_local),
        ("ISO 8601 (UTC)".to_owned(), info.iso_utc),
        ("Seconds".to_owned(), info.seconds),
        ("Milliseconds".to_owned(), info.millis),
    ];

    let mut list = div()
        .id("preview-ts-scroll")
        .size_full()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0));

    for (idx, (label, val)) in rows.into_iter().enumerate() {
        let cb = Rc::clone(on_copy_snippet);
        let val_copy = val.clone();
        let row_key = SharedString::from(format!("ts-row-{idx}"));
        let row_key_click = row_key.clone();
        let show_copied = copied_badge == Some(row_key.as_ref());
        list = list.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .flex_shrink_0()
                .rounded(px(7.0))
                .bg(if show_copied {
                    palette.accent_green_soft
                } else {
                    palette.bg_elevated
                })
                .hover(|s| {
                    if show_copied {
                        s
                    } else {
                        s.bg(palette.bg_hover)
                    }
                })
                .pl(px(10.0))
                .pr(px(6.0))
                .py(px(6.0))
                .on_click(move |_, _, cx| cb(row_key_click.clone(), val_copy.clone(), cx))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(palette.text_muted)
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
                                .text_color(palette.text_primary)
                                .child(val),
                        )
                        .child(
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(5.0))
                                .bg(palette.bg_surface)
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .text_color(if show_copied {
                                    palette.accent_green
                                } else {
                                    palette.text_secondary
                                })
                                .child(if show_copied {
                                    format!("{} ✓", crate::t!("preview.copied"))
                                } else {
                                    crate::t!("preview.copy").to_string()
                                }),
                        ),
                ),
        );
    }

    list.into_any_element()
}

pub(super) fn render_base64_main(
    prep: &PreparedPreview,
    inline_image: Option<Arc<Image>>,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    if let Some(decoded_img) = inline_image {
        return div()
            .size_full()
            .rounded(px(8.0))
            .bg(palette.bg_code)
            .p(px(10.0))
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
                            .rounded(px(6.0)),
                    ),
            )
            .child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded(px(5.0))
                    .bg(palette.accent_purple_soft)
                    .text_size(px(9.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.accent_purple)
                    .child(crate::t!("preview.inline_image").to_string()),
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
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(palette.accent_purple_soft)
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
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(if decoded_copied {
                                palette.accent_green_soft
                            } else {
                                palette.bg_elevated
                            })
                            .hover(|s| {
                                if decoded_copied {
                                    s
                                } else {
                                    s.bg(palette.bg_hover)
                                }
                            })
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if decoded_copied {
                                palette.accent_green
                            } else {
                                palette.text_secondary
                            })
                            .on_click(move |_, _, cx| {
                                copy_cb(
                                    SharedString::from("base64-copy-decoded"),
                                    decoded_str.clone(),
                                    cx,
                                )
                            })
                            .child(if decoded_copied {
                                format!("{} ✓", crate::t!("preview.copied"))
                            } else {
                                crate::t!("preview.copy_decoded").to_string()
                            }),
                    ),
            )
        })
        .child(
            div()
                .id("base64-decoded-scroll")
                .flex_1()
                .min_h_0()
                .rounded(px(8.0))
                .bg(palette.bg_code)
                .p(px(9.0))
                .overflow_y_scroll()
                .font_family(mono_font_family())
                .text_size(px(11.0))
                .line_height(px(15.0))
                .text_color(palette.text_primary)
                .child(prep.base64_decoded_truncated.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(8.0))
                .bg(palette.bg_elevated)
                .p(px(8.0))
                .font_family(mono_font_family())
                .text_size(px(10.0))
                .line_height(px(13.0))
                .text_color(palette.text_muted)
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
    let footer_hint = if is_json {
        format!("{} 字符 · 已自动缩进", prep.char_count)
    } else {
        format!("{} 行 · {} 字符", prep.code_total_lines, prep.char_count)
    };

    let code_body = if let Some(textarea) = selectable_textarea {
        let on_copy_sel = Rc::clone(&callbacks.on_copy_snippet);
        div()
            .id("preview-code-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(px(9.0))
            .bg(palette.bg_code)
            .px(px(6.0))
            .py(px(5.0))
            .overflow_hidden()
            .child(render_selectable_text_box(
                "preview-code-selectable",
                textarea,
                SelectableTextSpec {
                    font_px: spx(ui_scale, 11.0),
                    line_px: spx(ui_scale, 16.0),
                    font_family: mono_font_family().into(),
                    text_color: palette.text_primary,
                    primary_modifier_is_command:
                        crate::platform_bridge::primary_modifier_is_command(),
                },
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
            .rounded(px(9.0))
            .bg(palette.bg_code)
            .px(px(10.0))
            .py(px(9.0))
            .overflow_y_scroll()
            .flex()
            .items_start()
            .gap(px(9.0))
            .child(
                div()
                    .w(px((gutter_w * ui_scale).round()))
                    .flex_shrink_0()
                    .font_family(mono_font_family())
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 16.0)))
                    .text_color(palette.text_muted)
                    .text_right()
                    .child(line_numbers),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono_font_family())
                    .text_size(px(spx(ui_scale, 11.0)))
                    .line_height(px(spx(ui_scale, 16.0)))
                    .text_color(palette.text_primary)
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
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(if is_json {
                            palette.accent_green_soft
                        } else {
                            palette.accent_purple_soft
                        })
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if is_json {
                            palette.accent_green
                        } else {
                            palette.accent_purple
                        })
                        .child(badge_text),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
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
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(palette.accent_blue_soft)
                            .font_family(mono_font_family())
                            .text_size(px(9.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.accent_blue)
                            .child("RTF"),
                    )
                    .child(
                        div()
                            .id("plain-copy-btn")
                            .cursor_pointer()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(if plain_copied {
                                palette.accent_green_soft
                            } else {
                                palette.bg_elevated
                            })
                            .hover(|s| {
                                if plain_copied {
                                    s
                                } else {
                                    s.bg(palette.bg_hover)
                                }
                            })
                            .text_size(px(10.0))
                            .text_color(if plain_copied {
                                palette.accent_green
                            } else {
                                palette.text_secondary
                            })
                            .on_click(move |_, _, cx| {
                                on_copy_snippet(
                                    SharedString::from("plain-copy-btn"),
                                    plain_full.clone(),
                                    cx,
                                )
                            })
                            .child(if plain_copied {
                                format!("{} ✓", crate::t!("preview.copied"))
                            } else {
                                crate::t!("footer.paste_plain").to_string()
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
                    .rounded(px(8.0))
                    .bg(palette.bg_code)
                    .px(px(6.0))
                    .py(px(5.0))
                    .overflow_hidden()
                    .child(render_selectable_text_box(
                        "preview-plain-selectable",
                        textarea,
                        SelectableTextSpec {
                            font_px: spx(ui_scale, 12.0),
                            line_px: spx(ui_scale, 18.0),
                            font_family: ui_font_family().into(),
                            text_color: palette.text_primary,
                            primary_modifier_is_command:
                                crate::platform_bridge::primary_modifier_is_command(),
                        },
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
                    .rounded(px(8.0))
                    .bg(palette.bg_code)
                    .px(px(10.0))
                    .py(px(9.0))
                    .overflow_y_scroll()
                    .text_size(px(spx(ui_scale, 12.0)))
                    .line_height(px(spx(ui_scale, 18.0)))
                    .text_color(palette.text_primary)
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
    let ranges = highlight_match_ranges(text, query);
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

/// Maps precomputed lexical token spans to active theme `HighlightStyle` colors.
pub fn tokens_to_highlights(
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
    use cbx_engine::tokenize_syntax;
    use cbx_model::ThemeId;

    use super::*;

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
