//! Subcards for syntax-highlighted or selectable code/JSON blocks and plain/rich text previews,
//! plus search-query and lexical token highlight mappers.

use std::ops::Range;
use std::rc::Rc;

use cbx_content::SyntaxTokenKind;
use cbx_content::highlight_match_ranges;
use cbx_domain::{ClipItem, ClipKind};
use cbx_ui_primitives::{
    SelectableTextSpec, ThemePalette, mono_font_family, render_selectable_text_box, spx,
    ui_font_family,
};
use gpui_kit::component::input::TextareaState;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Entity, FontWeight, HighlightStyle, SharedString, StyledText, div, px};

use super::{PreparedPreview, PreviewCallbacks, PreviewRenderProps};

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

/// Renders the pure-white code/JSON preview subcard (`r=10, bg_subcard #FFFFFF, p=[10,12]`)
/// with right-aligned line numbers and `Fira Code` monospace body.
pub(super) fn render_code_main(
    _item: &ClipItem,
    prep: &PreparedPreview,
    selectable_textarea: Option<&Entity<TextareaState>>,
    ui_scale: f32,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let visible = prep.code_visible.clone();
    let line_numbers = prep.code_line_numbers.clone();
    let gutter_w = prep.code_gutter_width;
    let highlights = tokens_to_highlights(&prep.code_tokens, palette);

    if let Some(textarea) = selectable_textarea
        && highlights.is_empty()
    {
        let on_copy_sel = Rc::clone(&callbacks.on_copy_snippet);
        return div()
            .id("preview-code-scroll")
            .size_full()
            .min_h_0()
            .rounded(px(spx(ui_scale, 10.0)))
            .bg(palette.bg_detail_well)
            .py(px(spx(ui_scale, 10.0)))
            .px(px(spx(ui_scale, 12.0)))
            .overflow_hidden()
            .child(render_selectable_text_box(
                "preview-code-selectable",
                textarea,
                SelectableTextSpec {
                    font_px: spx(ui_scale, 10.5),
                    line_px: spx(ui_scale, 16.0),
                    font_family: mono_font_family().into(),
                    text_color: palette.text_primary,
                    primary_modifier_is_command:
                        cbx_ui_core::platform_bridge::primary_modifier_is_command(),
                },
                Rc::new(move |sel, cx| {
                    on_copy_sel(SharedString::from("preview-copy-selected"), sel, cx);
                }),
            ))
            .into_any_element();
    }

    div()
        .id("preview-code-scroll")
        .size_full()
        .min_h_0()
        .rounded(px(spx(ui_scale, 10.0)))
        .bg(palette.bg_detail_well)
        .py(px(spx(ui_scale, 10.0)))
        .px(px(spx(ui_scale, 12.0)))
        .overflow_y_scroll()
        .flex()
        .items_start()
        .gap(px(spx(ui_scale, 9.0)))
        .child(
            div()
                .w(px((gutter_w * ui_scale).round()))
                .flex_shrink_0()
                .font_family(mono_font_family())
                .text_size(px(spx(ui_scale, 10.0)))
                .line_height(px(spx(ui_scale, 16.0)))
                .text_color(palette.text_placeholder)
                .text_right()
                .child(line_numbers),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font_family(mono_font_family())
                .text_size(px(spx(ui_scale, 10.5)))
                .line_height(px(spx(ui_scale, 16.0)))
                .text_color(palette.text_primary)
                .child(if highlights.is_empty() {
                    StyledText::new(visible).into_any_element()
                } else {
                    StyledText::new(visible)
                        .with_highlights(highlights)
                        .into_any_element()
                }),
        )
        .into_any_element()
}

/// Renders the pure-white plain/rich text preview subcard (`r=10, bg_subcard #FFFFFF, p=[10,12]`),
/// preserving real-time search query highlighting and drag-to-select snippet copying.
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
        .rounded(px(spx(ui_scale, 10.0)))
        .bg(palette.bg_detail_well)
        .py(px(spx(ui_scale, 10.0)))
        .px(px(spx(ui_scale, 12.0)))
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 8.0)))
        .overflow_hidden()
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
                            .px(px(spx(ui_scale, 6.0)))
                            .py(px(spx(ui_scale, 2.0)))
                            .rounded(px(spx(ui_scale, 5.0)))
                            .bg(palette.accent_blue_soft)
                            .font_family(mono_font_family())
                            .text_size(px(spx(ui_scale, 9.0)))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.accent_blue)
                            .child("RTF"),
                    )
                    .child(
                        div()
                            .id("plain-copy-btn")
                            .cursor_pointer()
                            .px(px(spx(ui_scale, 8.0)))
                            .py(px(spx(ui_scale, 2.0)))
                            .rounded(px(spx(ui_scale, 5.0)))
                            .bg(if plain_copied {
                                palette.accent_green_soft
                            } else {
                                palette.bg_control_secondary
                            })
                            .text_size(px(spx(ui_scale, 9.5)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if plain_copied {
                                palette.accent_green_ink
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
                                format!("{} ✓", cbx_config::t!("preview.copied"))
                            } else {
                                cbx_config::t!("footer.paste_plain").to_string()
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
                    .overflow_hidden()
                    .child(render_selectable_text_box(
                        "preview-plain-selectable",
                        textarea,
                        SelectableTextSpec {
                            font_px: spx(ui_scale, 11.5),
                            line_px: spx(ui_scale, 17.5),
                            font_family: ui_font_family().into(),
                            text_color: palette.text_primary,
                            primary_modifier_is_command:
                                cbx_ui_core::platform_bridge::primary_modifier_is_command(),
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
                    .overflow_y_scroll()
                    .text_size(px(spx(ui_scale, 11.5)))
                    .line_height(px(spx(ui_scale, 17.5)))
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
                    color: Some(palette.accent_amber_ink),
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
                SyntaxTokenKind::Amber => palette.accent_amber_ink,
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
    use cbx_content::tokenize_syntax;
    use cbx_domain::ThemeId;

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
