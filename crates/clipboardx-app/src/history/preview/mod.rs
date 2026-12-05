pub mod media_file;
pub mod smart_cards;
pub mod text_code;

use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use clipboardx_core::inspector::strip_tracking_params;
pub use clipboardx_core::parsers::{
    ColorFormats, JwtParts, SyntaxTokenKind, TimestampFormats, UrlParts, compute_color_formats,
    decode_base64_bytes, decode_base64_utf8, decode_jwt, format_unix_timestamp_with_offset,
    parse_url_parts, tokenize_syntax,
};
use clipboardx_core::semantic::analyze_semantics;
use clipboardx_core::service::format_bytes;
use clipboardx_model::{
    ClipItem, ClipItemId, ClipKind, LayoutSpec, SemanticInsights, SmartSubtype,
};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Entity, FontWeight, Image, SharedString, Window, div, px};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon};
use crate::theme::glass::with_alpha;
use crate::theme::{GlassTokens, ThemePalette, mono_font_family, ui_weight_bold};

pub(crate) use self::media_file::{extract_file_paths_from_item, format_file_paths_for_copy};
use self::media_file::{render_files_main, render_image_main};
use self::smart_cards::{
    render_color_main, render_masked_sensitive_body, render_semantic_insights_strip,
};
pub use self::text_code::build_query_highlights;
pub(crate) use self::text_code::{line_number_gutter_width, tokens_to_highlights};
use self::text_code::{
    render_base64_main, render_code_main, render_jwt_main, render_plain_text_main,
    render_timestamp_main, render_url_main,
};

/// Maximum UTF-8 byte window loaded into UI preview widgets & `TextareaState` (`64 KiB`),
/// preventing multi-megabyte log/JSON clips from spiking UI memory while full lossless payloads
/// remain in encrypted SQLite for paste operations.
pub const MAX_PREVIEW_TEXT_BYTES: usize = 64 * 1024;

/// Returns a UTF-8 char-boundary-safe prefix slice capped at `max_bytes`, plus a flag indicating
/// whether truncation occurred.
pub fn slice_utf8_preview_window(input: &str, max_bytes: usize) -> (&str, bool) {
    if input.len() <= max_bytes {
        return (input, false);
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    (&input[..end], true)
}

/// Caps text loaded into read-only `TextareaState` widgets strictly to `MAX_PREVIEW_TEXT_BYTES`
/// (appending an ellipsis when truncated while keeping total byte length `<= 64 KiB`).
pub fn clamp_textarea_preview_text(input: &str) -> String {
    let (prefix, truncated) = slice_utf8_preview_window(input, MAX_PREVIEW_TEXT_BYTES);
    if !truncated {
        return prefix.to_owned();
    }
    let ellipsis = "…";
    let (tight, _) = slice_utf8_preview_window(
        prefix,
        MAX_PREVIEW_TEXT_BYTES.saturating_sub(ellipsis.len()),
    );
    let mut out = String::with_capacity(tight.len() + ellipsis.len());
    out.push_str(tight);
    out.push_str(ellipsis);
    out
}

/// Shared callback aliases for preview card interactive actions.
pub type WindowAction = Rc<dyn Fn(&mut Window, &mut App)>;
pub type AppAction = Rc<dyn Fn(&mut App)>;
pub type StringAction = Rc<dyn Fn(String)>;
pub type SnippetCopyAction = Rc<dyn Fn(SharedString, String, &mut App)>;
pub type SaveImageAction = Rc<dyn Fn(ClipItemId, &mut App)>;

/// Actions emitted from interactive buttons inside the right preview pane.
#[derive(Clone)]
pub struct PreviewCallbacks {
    pub on_copy: Rc<dyn Fn(ClipItemId, bool)>,
    pub on_copy_snippet: SnippetCopyAction,
    pub on_open_url: StringAction,
    pub on_reveal_file: StringAction,
    pub on_save_image: SaveImageAction,
    pub on_toggle_image_scale: AppAction,
    pub on_run_ocr: Rc<dyn Fn(ClipItemId)>,
    pub on_toggle_pin: Rc<dyn Fn(ClipItemId)>,
    pub on_pin_to_screen: Rc<dyn Fn(ClipItemId)>,
    pub on_edit_alias: WindowAction,
    pub on_edit_group: WindowAction,
    pub on_edit_content: WindowAction,
    pub on_delete: SaveImageAction,
    pub on_toggle_reveal_sensitive: AppAction,
}

/// Precomputed heavy preview artifacts (JSON formatting, JWT decoding, URL parsing, color math,
/// lexical token spans, and filesystem `Path::exists()` checks) cached once when a clip item is
/// selected so VSync animations and rapid hover frames execute with zero disk I/O or redundant parsing.
#[derive(Clone)]
pub struct PreparedPreview {
    pub item_id: ClipItemId,
    pub char_count: usize,
    pub line_count: usize,
    pub image_dims: (u64, u64),
    pub color_hex: String,
    pub color_formats: Option<ColorFormats>,
    pub file_entries: Vec<(String, bool)>,
    pub url_clean: String,
    pub url_parts: Option<UrlParts>,
    pub url_truncated: String,
    pub timestamp_formats: Option<TimestampFormats>,
    pub jwt_parts: Option<JwtParts>,
    pub jwt_header_compact: String,
    pub jwt_header_tokens: Vec<(Range<usize>, SyntaxTokenKind)>,
    pub jwt_payload_vis: String,
    pub jwt_payload_tokens: Vec<(Range<usize>, SyntaxTokenKind)>,
    pub code_formatted: String,
    pub code_visible: String,
    pub code_tokens: Vec<(Range<usize>, SyntaxTokenKind)>,
    pub code_total_lines: usize,
    pub code_line_numbers: String,
    pub code_gutter_width: f32,
    pub plain_truncated: String,
    pub base64_decoded_full: Option<String>,
    pub base64_decoded_truncated: String,
    pub base64_raw_truncated: String,
    pub semantic: SemanticInsights,
}

impl PreparedPreview {
    pub fn from_item(item: &ClipItem) -> Self {
        let meta: serde_json::Value =
            serde_json::from_str(&item.summary.meta_json).unwrap_or_default();
        let image_dims = (
            meta["width"].as_u64().unwrap_or(0),
            meta["height"].as_u64().unwrap_or(0),
        );
        let (char_count, line_count) =
            if matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText)
                && item.summary.subtype != SmartSubtype::Color
            {
                (
                    item.full_text.chars().count(),
                    item.full_text.lines().count().max(1),
                )
            } else {
                (0, 1)
            };

        let mut prep = Self {
            item_id: item.summary.id,
            char_count,
            line_count,
            image_dims,
            color_hex: String::new(),
            color_formats: None,
            file_entries: Vec::new(),
            url_clean: String::new(),
            url_parts: None,
            url_truncated: String::new(),
            timestamp_formats: None,
            jwt_parts: None,
            jwt_header_compact: String::new(),
            jwt_header_tokens: Vec::new(),
            jwt_payload_vis: String::new(),
            jwt_payload_tokens: Vec::new(),
            code_formatted: String::new(),
            code_visible: String::new(),
            code_tokens: Vec::new(),
            code_total_lines: 1,
            code_line_numbers: String::new(),
            code_gutter_width: 18.0,
            plain_truncated: String::new(),
            base64_decoded_full: None,
            base64_decoded_truncated: String::new(),
            base64_raw_truncated: String::new(),
            semantic: if matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText) {
                analyze_semantics(&item.full_text)
            } else {
                SemanticInsights::default()
            },
        };

        match item.summary.kind {
            ClipKind::Image => {}
            ClipKind::Files => {
                let paths = extract_file_paths_from_item(item);
                prep.file_entries = paths
                    .into_iter()
                    .enumerate()
                    .map(|(idx, p)| {
                        let exists = idx < 128 && Path::new(&p).exists();
                        (p, exists)
                    })
                    .collect();
            }
            ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
                SmartSubtype::Color => {
                    let hex_str = meta["color_hex"]
                        .as_str()
                        .unwrap_or(item.full_text.trim())
                        .to_owned();
                    prep.color_formats = Some(compute_color_formats(&hex_str));
                    prep.color_hex = hex_str;
                }
                SmartSubtype::Url => {
                    let raw_url = item.full_text.trim();
                    prep.url_clean = strip_tracking_params(raw_url);
                    prep.url_parts = Some(parse_url_parts(raw_url));
                    prep.url_truncated = truncate_preview_block(raw_url, 80, 8_000);
                }
                SmartSubtype::Jwt => {
                    let decoded = decode_jwt(item.full_text.trim());
                    prep.jwt_header_compact = decoded.header.replace('\n', " ");
                    prep.jwt_header_tokens = tokenize_syntax(&prep.jwt_header_compact, true);
                    prep.jwt_payload_vis = truncate_preview_block(&decoded.payload, 200, 16_000);
                    prep.jwt_payload_tokens = tokenize_syntax(&prep.jwt_payload_vis, true);
                    prep.jwt_parts = Some(decoded);
                }
                SmartSubtype::Timestamp => {
                    prep.timestamp_formats = Some(format_unix_timestamp_with_offset(
                        item.full_text.trim(),
                        clipboardx_platform::local_utc_offset_seconds(),
                    ));
                }
                SmartSubtype::Base64 => {
                    let raw = item.full_text.trim();
                    let decoded_opt = if raw.len() <= MAX_PREVIEW_TEXT_BYTES * 2 {
                        decode_base64_utf8(raw)
                    } else {
                        None
                    };
                    let decoded_display =
                        decoded_opt.as_deref().unwrap_or("<binary base64 payload>");
                    prep.base64_decoded_truncated =
                        truncate_preview_block(decoded_display, 200, 16_000);
                    prep.base64_decoded_full = decoded_opt;
                    prep.base64_raw_truncated = truncate_preview_block(raw, 4, 600);
                }
                SmartSubtype::Json | SmartSubtype::Code => {
                    let is_json = item.summary.subtype == SmartSubtype::Json;
                    let total_lines = if item.full_text.is_empty() {
                        1
                    } else {
                        item.full_text
                            .as_bytes()
                            .iter()
                            .filter(|&&b| b == b'\n')
                            .count()
                            + 1
                    };
                    let formatted = if item.full_text.len() <= MAX_PREVIEW_TEXT_BYTES {
                        if is_json {
                            let pretty =
                                serde_json::from_str::<serde_json::Value>(item.full_text.trim())
                                    .and_then(|v| serde_json::to_string_pretty(&v))
                                    .unwrap_or_else(|_| item.full_text.clone());
                            clamp_textarea_preview_text(&pretty)
                        } else {
                            item.full_text.clone()
                        }
                    } else {
                        clamp_textarea_preview_text(&item.full_text)
                    };
                    let visible = truncate_preview_block(&formatted, 400, 32_000);
                    let vis_lines = visible.lines().count().max(1);
                    prep.code_gutter_width = line_number_gutter_width(vis_lines);
                    prep.code_line_numbers = (1..=vis_lines)
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join("\n");
                    prep.code_total_lines = if item.full_text.len() <= MAX_PREVIEW_TEXT_BYTES {
                        formatted.lines().count().max(1)
                    } else {
                        total_lines
                    };
                    prep.code_tokens = tokenize_syntax(&visible, is_json);
                    prep.code_visible = visible;
                    prep.code_formatted = formatted;
                }
                SmartSubtype::Plain => {
                    let (windowed, _) =
                        slice_utf8_preview_window(&item.full_text, MAX_PREVIEW_TEXT_BYTES);
                    prep.plain_truncated = truncate_preview_block(windowed, 500, 24_000);
                }
            },
        }
        prep
    }
}

/// Bundled render inputs keeping `render_preview_card` clean without excessive arguments.
pub struct PreviewRenderProps<'a> {
    pub item: Option<&'a ClipItem>,
    pub prepared: Option<&'a PreparedPreview>,
    pub has_items: bool,
    pub image_preview: Option<Arc<Image>>,
    pub image_actual_size: bool,
    pub group_name: Option<&'a str>,
    pub copied_badge: Option<&'a str>,
    pub native_ocr_tag: &'a str,
    pub ocr_engine_available: bool,
    pub ocr_running: bool,
    pub search_query: &'a str,
    pub ui_scale: f32,
    pub right_pane_logical_w: f32,
    pub selectable_textarea: Option<&'a Entity<TextareaState>>,
    pub selected_snippet: Option<String>,
    pub mask_sensitive: bool,
    pub reveal_sensitive: bool,
    pub glass: &'a GlassTokens,
}

#[inline]
pub(super) fn spx(ui_scale: f32, base: f32) -> f32 {
    ((base * ui_scale) * 2.0).round() / 2.0
}

/// Renders the right-side Apple Liquid Glass floating preview island (`r=17`,
/// `glass.island_right_bg/border` + `island_card_shadow`, top single-line meta,
/// main preview body, and recessed action dock + 3D gradient CTA).
pub fn render_preview_card(
    props: PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let glass = props.glass;
    let Some(item) = props.item else {
        let (title_text, hint_text) = if props.has_items {
            (
                t!("preview.idle_title").to_string(),
                t!("preview.idle_hint").to_string(),
            )
        } else {
            (
                t!("search.empty_title").to_string(),
                t!("search.empty_hint").to_string(),
            )
        };
        return div()
            .size_full()
            .rounded(px(LayoutSpec::ISLAND_RADIUS))
            .bg(glass.island_right_bg)
            .border_1()
            .border_color(glass.island_right_border)
            .shadow(glass.island_card_shadow())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(7.0))
            .px(px(24.0))
            .child(
                div()
                    .size(px(38.0))
                    .rounded(px(12.0))
                    .bg(glass.accent_soft_bg)
                    .border_1()
                    .border_color(glass.accent_soft_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(mono_font_family())
                    .text_size(px(13.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(glass.accent_text)
                    .child("CX"),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(ui_weight_bold())
                    .text_color(glass.text_strong)
                    .child(title_text),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(glass.text_muted)
                    .text_center()
                    .child(hint_text),
            )
            .into_any_element();
    };

    let fallback_prep;
    let prep = if let Some(p) = props.prepared.filter(|p| p.item_id == item.summary.id) {
        p
    } else {
        fallback_prep = PreparedPreview::from_item(item);
        &fallback_prep
    };

    let top_meta = render_clean_top_meta(item, prep, &props, palette, callbacks);
    let semantic_strip = render_semantic_insights_strip(
        prep,
        props.copied_badge,
        props.mask_sensitive,
        props.reveal_sensitive,
        palette,
        glass,
        callbacks,
    );
    let is_masked_sensitive =
        props.mask_sensitive && !props.reveal_sensitive && prep.semantic.sensitive.is_some();
    let main_body = if is_masked_sensitive && let Some(sensitive) = prep.semantic.sensitive.as_ref()
    {
        render_masked_sensitive_body(sensitive, palette, glass, callbacks)
    } else {
        render_main_section(item, prep, &props, palette, callbacks)
    };

    let bottom_actions = render_clean_action_bar(item, &props, palette, callbacks);
    let card_px = if props.right_pane_logical_w < 380.0 {
        12.0
    } else {
        16.0
    };
    div()
        .size_full()
        .rounded(px(LayoutSpec::ISLAND_RADIUS))
        .bg(glass.island_right_bg)
        .border_1()
        .border_color(glass.island_right_border)
        .shadow(glass.island_card_shadow())
        .overflow_hidden()
        .pt(px(13.0))
        .px(px(card_px))
        .pb(px(12.0))
        .flex()
        .flex_col()
        .gap(px(11.0))
        .child(top_meta)
        .when_some(semantic_strip, |el, strip| el.child(strip))
        .child(
            div()
                .flex_1()
                .w_full()
                .min_w_0()
                .min_h_0()
                .overflow_hidden()
                .child(main_body),
        )
        .child(bottom_actions)
        .into_any_element()
}

fn render_main_section(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let copied_badge = props.copied_badge;
    let ui_scale = props.ui_scale;
    let selectable_textarea = props.selectable_textarea;
    let glass = props.glass;
    match item.summary.kind {
        ClipKind::Image => render_image_main(item, prep, props, palette, callbacks),
        ClipKind::Files => render_files_main(
            prep,
            copied_badge,
            palette,
            glass,
            &callbacks.on_copy_snippet,
            &callbacks.on_reveal_file,
        ),
        ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
            SmartSubtype::Color => render_color_main(
                prep,
                copied_badge,
                palette,
                glass,
                &callbacks.on_copy_snippet,
            ),
            SmartSubtype::Url => render_url_main(
                item,
                prep,
                copied_badge,
                palette,
                glass,
                &callbacks.on_copy_snippet,
                &callbacks.on_open_url,
            ),
            SmartSubtype::Jwt => render_jwt_main(
                prep,
                copied_badge,
                palette,
                glass,
                &callbacks.on_copy_snippet,
            ),
            SmartSubtype::Timestamp => render_timestamp_main(
                item,
                prep,
                copied_badge,
                palette,
                glass,
                &callbacks.on_copy_snippet,
            ),
            SmartSubtype::Base64 => render_base64_main(
                prep,
                props.image_preview.clone(),
                copied_badge,
                palette,
                glass,
                &callbacks.on_copy_snippet,
            ),
            SmartSubtype::Json | SmartSubtype::Code => render_code_main(
                item,
                prep,
                selectable_textarea,
                ui_scale,
                palette,
                glass,
                callbacks,
            ),
            SmartSubtype::Plain => render_plain_text_main(item, prep, props, palette, callbacks),
        },
    }
}

/// Renders the top metadata header with type indicator, title/alias, `r=999` group tag, and utility capsules.
fn render_clean_top_meta(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let glass = props.glass;
    let group_name = props.group_name;
    let image_actual_size = props.image_actual_size;
    let copied_badge = props.copied_badge;
    let summary = &item.summary;
    let source = summary.source_app_name.as_deref().unwrap_or("System");
    let alias_trimmed = summary.alias.trim();
    let has_alias = !alias_trimmed.is_empty();

    let (kind_label, dot_color) = match summary.kind {
        ClipKind::Image => (t!("filter.image").to_string(), glass.accent_primary),
        ClipKind::Files => (t!("filter.files").to_string(), palette.accent_amber),
        ClipKind::Text | ClipKind::RichText => match summary.subtype {
            SmartSubtype::Color => (t!("filter.color").to_string(), glass.accent_primary),
            SmartSubtype::Url => ("URL".to_owned(), glass.accent_primary),
            SmartSubtype::Jwt => ("JWT".to_owned(), palette.accent_amber),
            SmartSubtype::Json => ("JSON".to_owned(), palette.accent_green),
            SmartSubtype::Code => (t!("filter.code").to_string(), palette.accent_purple),
            SmartSubtype::Timestamp => (t!("preview.local_time").to_string(), palette.accent_amber),
            SmartSubtype::Base64 => ("Base64".to_owned(), palette.accent_purple),
            SmartSubtype::Plain => (t!("filter.text").to_string(), glass.accent_primary),
        },
    };
    let time_str = format_relative_time(summary.updated_at_ms);
    let size_metric = match summary.kind {
        ClipKind::Text | ClipKind::RichText
            if matches!(summary.subtype, SmartSubtype::Json | SmartSubtype::Code) =>
        {
            format!("{}L", prep.code_total_lines)
        }
        ClipKind::Text | ClipKind::RichText if summary.subtype != SmartSubtype::Color => {
            format!("{} ch", prep.char_count)
        }
        _ => format_bytes(summary.byte_size),
    };
    let on_group = Rc::clone(&callbacks.on_edit_group);

    let utility_chip: Option<AnyElement> = match summary.kind {
        ClipKind::Image => {
            let toggle_cb = Rc::clone(&callbacks.on_toggle_image_scale);
            let save_cb = Rc::clone(&callbacks.on_save_image);
            let img_id = summary.id;
            let img_saved = copied_badge == Some("top-img-save-chip");
            let label = if image_actual_size {
                t!("preview.actual_scale").to_string()
            } else {
                t!("preview.fit_scale").to_string()
            };
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .id("top-img-scale-chip")
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(glass.recessed_track_bg)
                            .hover(|s| s.bg(glass.row_hover_bg))
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.text_secondary)
                            .on_click(move |_, _, cx| toggle_cb(cx))
                            .child(label),
                    )
                    .child(
                        div()
                            .id("top-img-save-chip")
                            .cursor_pointer()
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(if img_saved {
                                glass.status_green_bg
                            } else {
                                glass.recessed_track_bg
                            })
                            .hover(|s| {
                                if img_saved {
                                    s
                                } else {
                                    s.bg(glass.row_hover_bg)
                                }
                            })
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .font_weight(ui_weight_bold())
                            .text_color(if img_saved {
                                glass.status_green_text
                            } else {
                                glass.text_secondary
                            })
                            .on_click(move |_, _, cx| save_cb(img_id, cx))
                            .child(if img_saved {
                                format!("{} ✓", t!("settings.saved"))
                            } else {
                                t!("preview.save_png").to_string()
                            }),
                    )
                    .into_any_element(),
            )
        }
        ClipKind::Text | ClipKind::RichText => match summary.subtype {
            SmartSubtype::Json | SmartSubtype::Code => {
                let cb = Rc::clone(&callbacks.on_copy_snippet);
                let text = if item.full_text.len() > MAX_PREVIEW_TEXT_BYTES {
                    item.full_text.clone()
                } else {
                    prep.code_formatted.clone()
                };
                let show_copied = copied_badge == Some("top-code-copy-chip");
                Some(
                    div()
                        .id("top-code-copy-chip")
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if show_copied {
                            glass.status_green_bg
                        } else {
                            glass.recessed_track_bg
                        })
                        .hover(|s| {
                            if show_copied {
                                s
                            } else {
                                s.bg(glass.row_hover_bg)
                            }
                        })
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(if show_copied {
                            glass.status_green_text
                        } else {
                            glass.text_secondary
                        })
                        .on_click(move |_, _, cx| {
                            cb(SharedString::from("top-code-copy-chip"), text.clone(), cx)
                        })
                        .child(if show_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else if summary.subtype == SmartSubtype::Json {
                            t!("preview.copy_formatted").to_string()
                        } else {
                            t!("preview.copy").to_string()
                        })
                        .into_any_element(),
                )
            }
            SmartSubtype::Url => {
                let cb = Rc::clone(&callbacks.on_copy_snippet);
                let clean = prep.url_clean.clone();
                let show_copied = copied_badge == Some("top-url-clean-chip");
                Some(
                    div()
                        .id("top-url-clean-chip")
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if show_copied {
                            glass.status_green_bg
                        } else {
                            glass.accent_soft_bg
                        })
                        .hover(|s| {
                            if show_copied {
                                s
                            } else {
                                s.bg(glass.row_hover_bg)
                            }
                        })
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(if show_copied {
                            glass.status_green_text
                        } else {
                            glass.accent_text
                        })
                        .on_click(move |_, _, cx| {
                            cb(SharedString::from("top-url-clean-chip"), clean.clone(), cx)
                        })
                        .child(if show_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            t!("url.copy_clean").to_string()
                        })
                        .into_any_element(),
                )
            }
            _ => None,
        },
        ClipKind::Files => {
            let paths: Vec<String> = prep.file_entries.iter().map(|(p, _)| p.clone()).collect();
            if paths.is_empty() {
                None
            } else {
                let cb = Rc::clone(&callbacks.on_copy_snippet);
                let joined = format_file_paths_for_copy(&paths);
                let show_copied = copied_badge == Some("top-files-copy-paths");
                Some(
                    div()
                        .id("top-files-copy-paths")
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if show_copied {
                            glass.status_green_bg
                        } else {
                            glass.recessed_track_bg
                        })
                        .hover(|s| {
                            if show_copied {
                                s
                            } else {
                                s.bg(glass.row_hover_bg)
                            }
                        })
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .font_weight(ui_weight_bold())
                        .text_color(if show_copied {
                            glass.status_green_text
                        } else {
                            glass.text_secondary
                        })
                        .on_click(move |_, _, cx| {
                            cb(
                                SharedString::from("top-files-copy-paths"),
                                joined.clone(),
                                cx,
                            )
                        })
                        .child(if show_copied {
                            format!("{} ✓", t!("preview.copied"))
                        } else {
                            t!("preview.copy_paths").to_string()
                        })
                        .into_any_element(),
                )
            }
        }
    };

    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .size(px(7.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(dot_color),
                )
                .child(
                    div()
                        .when(!has_alias, |el| el.flex_shrink_0())
                        .text_size(px(12.0))
                        .line_height(px(17.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.text_strong)
                        .truncate()
                        .child(if has_alias {
                            alias_trimmed.to_owned()
                        } else {
                            kind_label
                        }),
                )
                .when(!has_alias, |el| {
                    el.child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .text_color(glass.text_muted)
                            .truncate()
                            .child(format!("· {source}")),
                    )
                })
                .when_some(group_name, |el, gname| {
                    let cb = Rc::clone(&on_group);
                    el.child(
                        div()
                            .id("meta-group-tag")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(glass.accent_soft_bg)
                            .hover(|s| s.bg(with_alpha(glass.accent_primary, 0.20)))
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.accent_text)
                            .on_click(move |_, win, cx| cb(win, cx))
                            .child(gname.to_owned()),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_muted)
                        .child(format!("{time_str} · {size_metric}")),
                )
                .when_some(utility_chip, |el, chip| el.child(chip)),
        )
        .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActionDockMode {
    /// Wide preview pane: icons + text labels in the recessed dock.
    IconAndLabel,
    /// Standard dual-pane width: crisp text labels without icons so all actions + primary CTA fit.
    LabelOnly,
    /// Narrow / resized preview pane (or extra secondary action present): compact icon-only pills.
    IconOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActionBarLayout {
    dock_mode: ActionDockMode,
    show_cta_enter_glyph: bool,
    compact_cta_label: bool,
}

fn resolve_action_bar_layout(
    right_pane_logical_w: f32,
    dock_btn_count: usize,
    extra_right_btn_count: usize,
) -> ActionBarLayout {
    let card_px = if right_pane_logical_w < 380.0 {
        24.0
    } else {
        32.0
    };
    let avail_w = (right_pane_logical_w - card_px).max(160.0);
    let btns = dock_btn_count as f32;
    let extra_w = extra_right_btn_count as f32 * 70.0;
    let gap_w = 8.0;

    let icon_label_dock_w = 8.0 + btns * 56.0 + (btns - 1.0).max(0.0) * 2.0;
    let label_only_dock_w = 8.0 + btns * 40.0 + (btns - 1.0).max(0.0) * 2.0;
    let icon_only_dock_w = 8.0 + btns * 26.0 + (btns - 1.0).max(0.0) * 2.0;

    let full_cta_w = 96.0;
    let mid_cta_w = 78.0;
    let short_cta_w = 56.0;

    if icon_label_dock_w + gap_w + extra_w + full_cta_w <= avail_w {
        ActionBarLayout {
            dock_mode: ActionDockMode::IconAndLabel,
            show_cta_enter_glyph: true,
            compact_cta_label: false,
        }
    } else if label_only_dock_w + gap_w + extra_w + full_cta_w <= avail_w {
        ActionBarLayout {
            dock_mode: ActionDockMode::LabelOnly,
            show_cta_enter_glyph: true,
            compact_cta_label: false,
        }
    } else if label_only_dock_w + gap_w + extra_w + mid_cta_w <= avail_w {
        ActionBarLayout {
            dock_mode: ActionDockMode::LabelOnly,
            show_cta_enter_glyph: false,
            compact_cta_label: false,
        }
    } else if icon_only_dock_w + gap_w + extra_w + full_cta_w <= avail_w {
        ActionBarLayout {
            dock_mode: ActionDockMode::IconOnly,
            show_cta_enter_glyph: true,
            compact_cta_label: false,
        }
    } else if icon_only_dock_w + gap_w + extra_w + mid_cta_w <= avail_w {
        ActionBarLayout {
            dock_mode: ActionDockMode::IconOnly,
            show_cta_enter_glyph: false,
            compact_cta_label: false,
        }
    } else {
        ActionBarLayout {
            dock_mode: ActionDockMode::IconOnly,
            show_cta_enter_glyph: false,
            compact_cta_label: icon_only_dock_w + gap_w + extra_w + short_cta_w > avail_w - 4.0
                || icon_only_dock_w + gap_w + extra_w + mid_cta_w > avail_w,
        }
    }
}

/// Renders the floating bottom action dock: recessed `r=999` capsule dock on the left
/// (responsive across `IconAndLabel` / `LabelOnly` / `IconOnly` tiers; danger red `@0.92`),
/// conditional secondary glass pills, and the 3D gradient `Paste Now ↵` primary CTA on the right.
fn render_clean_action_bar(
    item: &ClipItem,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let ui_scale = props.ui_scale;
    let right_pane_logical_w = props.right_pane_logical_w;
    let selected_snippet = props.selected_snippet.clone();
    let copied_badge = props.copied_badge;
    let glass = props.glass;
    let act_font = spx(ui_scale, 10.5);
    let act_lh = spx(ui_scale, 14.0);
    let id = item.summary.id;
    let is_pinned = item.summary.is_pinned;
    let has_alias = !item.summary.alias.trim().is_empty();
    let has_group = item.summary.group_id.is_some();
    let is_editable_text = matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText);
    let is_url = is_editable_text && item.summary.subtype == SmartSubtype::Url;
    let show_plain_btn = item.summary.kind == ClipKind::RichText
        || matches!(
            item.summary.subtype,
            SmartSubtype::Json | SmartSubtype::Code
        );
    let dock_btn_count = if is_editable_text { 6 } else { 5 };
    let extra_right_btn_count = usize::from(is_url)
        + usize::from(!is_url && show_plain_btn)
        + usize::from(selected_snippet.is_some());
    let bar_layout =
        resolve_action_bar_layout(right_pane_logical_w, dock_btn_count, extra_right_btn_count);
    let show_dock_icons = matches!(
        bar_layout.dock_mode,
        ActionDockMode::IconAndLabel | ActionDockMode::IconOnly
    );
    let show_dock_labels = matches!(
        bar_layout.dock_mode,
        ActionDockMode::IconAndLabel | ActionDockMode::LabelOnly
    );
    let icon_only_dock = bar_layout.dock_mode == ActionDockMode::IconOnly;
    let dock_icon_sz = if icon_only_dock { 13.0 } else { 12.0 };

    let on_pin = Rc::clone(&callbacks.on_toggle_pin);
    let on_pin_screen = Rc::clone(&callbacks.on_pin_to_screen);
    let on_alias = Rc::clone(&callbacks.on_edit_alias);
    let on_group = Rc::clone(&callbacks.on_edit_group);
    let on_edit = Rc::clone(&callbacks.on_edit_content);
    let on_del = Rc::clone(&callbacks.on_delete);
    let on_paste = Rc::clone(&callbacks.on_copy);
    let on_paste_plain = Rc::clone(&callbacks.on_copy);
    let on_copy_selected = Rc::clone(&callbacks.on_copy_snippet);
    let on_open_url = Rc::clone(&callbacks.on_open_url);
    let selected_copied = copied_badge == Some("preview-copy-selected");
    let raw_url = item.full_text.trim().to_owned();

    let dock_px = match bar_layout.dock_mode {
        ActionDockMode::IconAndLabel => 8.0,
        ActionDockMode::LabelOnly => 7.5,
        ActionDockMode::IconOnly => 0.0,
    };

    div()
        .w_full()
        .h(px(31.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .flex_shrink_0()
                .h(px(29.0))
                .px(px(4.0))
                .py(px(3.0))
                .rounded_full()
                .bg(glass.recessed_dock_bg)
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    div()
                        .id("preview-act-favorite")
                        .cursor_pointer()
                        .h(px(23.0))
                        .when(icon_only_dock, |el| el.w(px(26.0)).justify_center())
                        .when(!icon_only_dock, |el| el.px(px(dock_px)))
                        .rounded_full()
                        .when(is_pinned, |el| {
                            el.bg(glass.pill_thumb_bg).shadow(glass.pill_thumb_shadow())
                        })
                        .hover(|s| {
                            if is_pinned {
                                s
                            } else {
                                s.bg(glass.row_hover_bg).text_color(glass.text_strong)
                            }
                        })
                        .active(|s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(if is_pinned {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_pinned {
                            palette.accent_amber
                        } else {
                            glass.text_body
                        })
                        .on_click(move |_, _, _| on_pin(id))
                        .when(show_dock_icons, |el| {
                            el.child(app_icon(
                                AppIcon::Star,
                                dock_icon_sz,
                                if is_pinned {
                                    palette.accent_amber
                                } else {
                                    glass.text_secondary
                                },
                            ))
                        })
                        .when(show_dock_labels, |el| {
                            el.child(if is_pinned {
                                t!("footer.favorited_state").to_string()
                            } else {
                                t!("footer.favorite").to_string()
                            })
                        }),
                )
                .child(
                    div()
                        .id("preview-act-alias")
                        .cursor_pointer()
                        .h(px(23.0))
                        .when(icon_only_dock, |el| el.w(px(26.0)).justify_center())
                        .when(!icon_only_dock, |el| el.px(px(dock_px)))
                        .rounded_full()
                        .when(has_alias, |el| {
                            el.bg(glass.pill_thumb_bg).shadow(glass.pill_thumb_shadow())
                        })
                        .hover(|s| {
                            if has_alias {
                                s
                            } else {
                                s.bg(glass.row_hover_bg).text_color(glass.text_strong)
                            }
                        })
                        .active(|s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(if has_alias {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if has_alias {
                            glass.text_strong
                        } else {
                            glass.text_body
                        })
                        .on_click(move |_, win, cx| on_alias(win, cx))
                        .when(show_dock_icons, |el| {
                            el.child(app_icon(AppIcon::Edit, dock_icon_sz, glass.text_secondary))
                        })
                        .when(show_dock_labels, |el| {
                            el.child(t!("preview.alias").to_string())
                        }),
                )
                .child(
                    div()
                        .id("preview-act-group")
                        .cursor_pointer()
                        .h(px(23.0))
                        .when(icon_only_dock, |el| el.w(px(26.0)).justify_center())
                        .when(!icon_only_dock, |el| el.px(px(dock_px)))
                        .rounded_full()
                        .when(has_group, |el| {
                            el.bg(glass.pill_thumb_bg).shadow(glass.pill_thumb_shadow())
                        })
                        .hover(|s| {
                            if has_group {
                                s
                            } else {
                                s.bg(glass.row_hover_bg).text_color(glass.text_strong)
                            }
                        })
                        .active(|s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(if has_group {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if has_group {
                            glass.accent_text
                        } else {
                            glass.text_body
                        })
                        .on_click(move |_, win, cx| on_group(win, cx))
                        .when(show_dock_icons, |el| {
                            el.child(app_icon(
                                AppIcon::Folder,
                                dock_icon_sz,
                                if has_group {
                                    glass.accent_text
                                } else {
                                    glass.text_secondary
                                },
                            ))
                        })
                        .when(show_dock_labels, |el| {
                            el.child(t!("preview.group_short").to_string())
                        }),
                )
                .when(is_editable_text, |el| {
                    el.child(
                        div()
                            .id("preview-act-edit")
                            .cursor_pointer()
                            .h(px(23.0))
                            .when(icon_only_dock, |d| d.w(px(26.0)).justify_center())
                            .when(!icon_only_dock, |d| d.px(px(dock_px)))
                            .rounded_full()
                            .hover(|s| s.bg(glass.row_hover_bg).text_color(glass.text_strong))
                            .active(|s| s.opacity(0.82))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(act_font))
                            .line_height(px(act_lh))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_body)
                            .on_click(move |_, win, cx| on_edit(win, cx))
                            .when(show_dock_icons, |d| {
                                d.child(app_icon(AppIcon::Code, dock_icon_sz, glass.text_secondary))
                            })
                            .when(show_dock_labels, |d| {
                                d.child(t!("preview.edit").to_string())
                            }),
                    )
                })
                .child(
                    div()
                        .id("preview-act-pin-screen")
                        .cursor_pointer()
                        .h(px(23.0))
                        .when(icon_only_dock, |el| el.w(px(26.0)).justify_center())
                        .when(!icon_only_dock, |el| el.px(px(dock_px)))
                        .rounded_full()
                        .hover(|s| s.bg(glass.row_hover_bg).text_color(glass.accent_text))
                        .active(|s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_body)
                        .on_click(move |_, _, _| on_pin_screen(id))
                        .when(show_dock_icons, |el| {
                            el.child(app_icon(
                                AppIcon::PinScreen,
                                dock_icon_sz,
                                glass.text_secondary,
                            ))
                        })
                        .when(show_dock_labels, |el| {
                            el.child(t!("preview.pin_screen_short").to_string())
                        }),
                )
                .child(
                    div()
                        .id("preview-act-del")
                        .cursor_pointer()
                        .h(px(23.0))
                        .when(icon_only_dock, |el| el.w(px(26.0)).justify_center())
                        .when(!icon_only_dock, |el| el.px(px(dock_px)))
                        .rounded_full()
                        .hover(|s| s.bg(with_alpha(palette.accent_red, 0.12)))
                        .active(|s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.danger_text)
                        .on_click(move |_, _, cx| on_del(id, cx))
                        .when(show_dock_icons, |el| {
                            el.child(app_icon(AppIcon::Trash, dock_icon_sz, glass.danger_text))
                        })
                        .when(show_dock_labels, |el| {
                            el.child(t!("preview.delete").to_string())
                        }),
                ),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(6.0))
                .when(is_url, |el| {
                    let u = raw_url.clone();
                    el.child(
                        div()
                            .id("preview-act-open-url")
                            .cursor_pointer()
                            .h(px(29.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(glass.card_bg)
                            .border_1()
                            .border_color(glass.hairline_border_strong)
                            .hover(|s| s.bg(glass.accent_soft_bg).text_color(glass.accent_text))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(act_font))
                            .line_height(px(act_lh))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_secondary)
                            .on_click(move |_, _, _| on_open_url(u.clone()))
                            .child(app_icon(AppIcon::External, 11.0, glass.accent_text))
                            .child(t!("preview.open_short").to_string()),
                    )
                })
                .when(!is_url && show_plain_btn, |el| {
                    el.child(
                        div()
                            .id("preview-act-paste-plain")
                            .cursor_pointer()
                            .h(px(29.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(glass.card_bg)
                            .border_1()
                            .border_color(glass.hairline_border_strong)
                            .hover(|s| s.bg(glass.row_hover_bg).text_color(glass.text_strong))
                            .active(|s| s.opacity(0.82))
                            .flex()
                            .items_center()
                            .text_size(px(act_font))
                            .line_height(px(act_lh))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_secondary)
                            .on_click(move |_, _, _| on_paste_plain(id, true))
                            .child(t!("footer.paste_plain").to_string()),
                    )
                })
                .when_some(selected_snippet, |el, snippet| {
                    let cb = Rc::clone(&on_copy_selected);
                    el.child(
                        div()
                            .id("preview-act-copy-selected")
                            .cursor_pointer()
                            .h(px(29.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(if selected_copied {
                                glass.status_green_bg
                            } else {
                                glass.accent_soft_bg
                            })
                            .border_1()
                            .border_color(if selected_copied {
                                glass.status_green_border
                            } else {
                                glass.accent_soft_border
                            })
                            .flex()
                            .items_center()
                            .text_size(px(act_font))
                            .line_height(px(act_lh))
                            .font_weight(ui_weight_bold())
                            .text_color(if selected_copied {
                                glass.status_green_text
                            } else {
                                glass.accent_text
                            })
                            .on_click(move |_, _, cx| {
                                cb(
                                    SharedString::from("preview-copy-selected"),
                                    snippet.clone(),
                                    cx,
                                )
                            })
                            .child(if selected_copied {
                                format!("{} ✓", t!("preview.copied"))
                            } else {
                                t!("preview.copy_selected").to_string()
                            }),
                    )
                })
                .child(
                    div()
                        .id("preview-act-paste")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .h(px(31.0))
                        .pl(px(spx(
                            ui_scale,
                            if bar_layout.compact_cta_label {
                                11.0
                            } else if bar_layout.show_cta_enter_glyph {
                                14.0
                            } else {
                                12.0
                            },
                        )))
                        .pr(px(spx(
                            ui_scale,
                            if bar_layout.compact_cta_label {
                                11.0
                            } else if bar_layout.show_cta_enter_glyph {
                                13.0
                            } else {
                                12.0
                            },
                        )))
                        .rounded_full()
                        .bg(glass.primary_cta_bg())
                        .border_1()
                        .border_color(glass.cta_border)
                        .shadow(glass.primary_cta_shadow())
                        .hover(|s| s.opacity(0.94))
                        .active(|s| s.opacity(0.84))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .on_click(move |_, _, _| on_paste(id, false))
                        .child(
                            div()
                                .text_size(px(spx(ui_scale, 11.5)))
                                .line_height(px(spx(ui_scale, 16.0)))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.accent_on_primary)
                                .child(if bar_layout.compact_cta_label {
                                    t!("footer.paste").to_string()
                                } else {
                                    t!("footer.paste_now").to_string()
                                }),
                        )
                        .when(bar_layout.show_cta_enter_glyph, |el| {
                            el.child(
                                div()
                                    .text_size(px(spx(ui_scale, 10.5)))
                                    .line_height(px(spx(ui_scale, 14.0)))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(with_alpha(glass.accent_on_primary, 0.85))
                                    .child("↵"),
                            )
                        }),
                ),
        )
        .into_any_element()
}

/// Formats relative elapsed timestamps concisely for list rows and metadata.
pub fn format_relative_time(timestamp_ms: i64) -> String {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(timestamp_ms);
    let diff_secs = ((now_ms - timestamp_ms) / 1000).max(0);
    if diff_secs < 45 {
        t!("preview.just_now").to_string()
    } else if diff_secs < 3600 {
        format!("{}m", (diff_secs / 60).max(1))
    } else if diff_secs < 86_400 {
        format!("{}h", diff_secs / 3600)
    } else {
        format!("{}d", diff_secs / 86_400)
    }
}

pub(crate) fn truncate_preview_block(input: &str, max_lines: usize, max_chars: usize) -> String {
    let (windowed, byte_capped) = slice_utf8_preview_window(input, MAX_PREVIEW_TEXT_BYTES);
    let mut lines = Vec::new();
    let mut more_lines = false;
    for (idx, line) in windowed.lines().enumerate() {
        if idx >= max_lines {
            more_lines = true;
            break;
        }
        lines.push(line);
    }
    if more_lines || byte_capped {
        lines.push("...");
    }
    let out = lines.join("\n");
    if out.chars().count() > max_chars {
        let mut s: String = out.chars().take(max_chars).collect();
        s.push('…');
        return clamp_textarea_preview_text(&s);
    }
    clamp_textarea_preview_text(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipboardx_model::ClipSummary;

    #[test]
    fn prepared_preview_caches_json_color_and_url_artifacts() {
        let json_item = ClipItem {
            summary: ClipSummary {
                id: ClipItemId(7),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Json,
                content_hash: "h".to_owned(),
                preview_text: "{\"a\":1}".to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                source_app_name: None,
                byte_size: 7,
                is_pinned: false,
                pin_order: None,
                group_id: None,
                created_at_ms: 0,
                updated_at_ms: 0,
                use_count: 1,
                thumb_ref: None,
                detected_lang: Some("json".to_owned()),
                meta_json: "{}".to_owned(),
                match_snippet: None,
            },
            full_text: "{\"a\":1,\"b\":2}".to_owned(),
            payload_inline: None,
            blob_ref: None,
        };
        let prep_json = PreparedPreview::from_item(&json_item);
        assert_eq!(prep_json.item_id, ClipItemId(7));
        assert_eq!(prep_json.char_count, 13);
        assert_eq!(prep_json.code_total_lines, 4);
        assert_eq!(prep_json.code_line_numbers, "1\n2\n3\n4");

        let mut url_item = json_item;
        url_item.summary.id = ClipItemId(8);
        url_item.summary.subtype = SmartSubtype::Url;
        url_item.full_text = "https://example.com/path?utm_source=x&key=val".to_owned();
        let prep_url = PreparedPreview::from_item(&url_item);
        assert_eq!(prep_url.url_clean, "https://example.com/path?key=val");
        assert_eq!(
            prep_url.url_parts.as_ref().map(|p| p.host.as_str()),
            Some("example.com")
        );
    }

    #[test]
    fn large_text_and_code_previews_cap_at_64kb_utf8_boundary() {
        let huge_cjk = "剪贴板超大日志测试内容\n".repeat(3600);
        assert!(huge_cjk.len() > MAX_PREVIEW_TEXT_BYTES);

        let (sliced, truncated) = slice_utf8_preview_window(&huge_cjk, MAX_PREVIEW_TEXT_BYTES);
        assert!(truncated);
        assert!(sliced.len() <= MAX_PREVIEW_TEXT_BYTES);
        assert!(huge_cjk.is_char_boundary(sliced.len()));

        let clamped = clamp_textarea_preview_text(&huge_cjk);
        assert!(clamped.len() <= MAX_PREVIEW_TEXT_BYTES);
        assert!(clamped.ends_with('…'));

        let big_code_item = ClipItem {
            summary: ClipSummary {
                id: ClipItemId(99),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Code,
                content_hash: "big".to_owned(),
                preview_text: "log".to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                source_app_name: None,
                byte_size: huge_cjk.len() as u64,
                is_pinned: false,
                pin_order: None,
                group_id: None,
                created_at_ms: 0,
                updated_at_ms: 0,
                use_count: 1,
                thumb_ref: None,
                detected_lang: Some("log".to_owned()),
                meta_json: "{}".to_owned(),
                match_snippet: None,
            },
            full_text: huge_cjk,
            payload_inline: None,
            blob_ref: None,
        };
        let prep = PreparedPreview::from_item(&big_code_item);
        assert!(prep.code_formatted.len() <= MAX_PREVIEW_TEXT_BYTES);
        assert!(prep.code_visible.len() <= MAX_PREVIEW_TEXT_BYTES);
        assert!(prep.code_total_lines >= 3600);
    }

    #[test]
    fn prepared_preview_populates_semantic_insights_for_cron_url_otp_and_secrets() {
        let make_item = |text: &str, subtype: SmartSubtype| ClipItem {
            summary: ClipSummary {
                id: ClipItemId(101),
                kind: ClipKind::Text,
                subtype,
                content_hash: "sem".to_owned(),
                preview_text: text.to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                source_app_name: None,
                byte_size: text.len() as u64,
                is_pinned: false,
                pin_order: None,
                group_id: None,
                created_at_ms: 0,
                updated_at_ms: 0,
                use_count: 1,
                thumb_ref: None,
                detected_lang: None,
                meta_json: "{}".to_owned(),
                match_snippet: None,
            },
            full_text: text.to_owned(),
            payload_inline: None,
            blob_ref: None,
        };

        let cron_prep = PreparedPreview::from_item(&make_item("0 9 * * 1-5", SmartSubtype::Plain));
        assert!(cron_prep.semantic.cron.is_some());

        let url_prep = PreparedPreview::from_item(&make_item(
            "https://example.com/p?utm_source=x&fbclid=1&id=42",
            SmartSubtype::Url,
        ));
        assert_eq!(
            url_prep.semantic.cleaned_url.as_deref(),
            Some("https://example.com/p?id=42")
        );
        assert_eq!(url_prep.semantic.stripped_tracking_params.len(), 2);

        let otp_prep = PreparedPreview::from_item(&make_item("482910", SmartSubtype::Plain));
        assert_eq!(otp_prep.semantic.otp_code.as_deref(), Some("482910"));

        let secret_prep = PreparedPreview::from_item(&make_item(
            "ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            SmartSubtype::Plain,
        ));
        assert!(secret_prep.semantic.sensitive.is_some());
    }

    #[test]
    fn action_bar_layout_adapts_cleanly_across_wide_default_and_narrow_panes() {
        // Wide user-resized pane: full icons + labels + enter glyph.
        let wide = resolve_action_bar_layout(460.0, 5, 0);
        assert_eq!(wide.dock_mode, ActionDockMode::IconAndLabel);
        assert!(wide.show_cta_enter_glyph);
        assert!(!wide.compact_cta_label);

        // Default 716px dual pane (~364px right pane) for images (5 dock buttons):
        // fits crisp text labels + full primary CTA without clipping.
        let default_img = resolve_action_bar_layout(364.0, 5, 0);
        assert_eq!(default_img.dock_mode, ActionDockMode::LabelOnly);
        assert!(default_img.show_cta_enter_glyph);
        assert!(!default_img.compact_cta_label);

        // Default 716px dual pane with extra secondary button (e.g. URL/Code + 6 dock buttons):
        // collapses dock cleanly to compact icon-only pills so all right CTAs fit.
        let default_code = resolve_action_bar_layout(364.0, 6, 1);
        assert_eq!(default_code.dock_mode, ActionDockMode::IconOnly);

        // Minimum 560px dual pane (~261px right pane): compact icons + unobstructed CTA.
        let min_narrow = resolve_action_bar_layout(261.0, 5, 0);
        assert_eq!(min_narrow.dock_mode, ActionDockMode::IconOnly);
    }
}
