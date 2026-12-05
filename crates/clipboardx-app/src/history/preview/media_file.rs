use std::rc::Rc;

use clipboardx_core::service::format_bytes;
use clipboardx_model::{ClipItem, LayoutSpec};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, BoxShadow, FontWeight, ImageSource, ObjectFit, SharedString, div, img, point, px,
    rgba,
};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon};
use crate::theme::glass::with_alpha;
use crate::theme::{
    GlassTokens, ThemePalette, mono_font_family, ui_weight_bold, vertical_gradient,
};

use super::{
    PreparedPreview, PreviewCallbacks, PreviewRenderProps, SnippetCopyAction, StringAction, spx,
};

/// Extracts canonical file path entries from a `ClipKind::Files` clip item (`meta_json["paths"]`
/// falling back to non-empty lines of `full_text`).
pub(crate) fn extract_file_paths_from_item(item: &ClipItem) -> Vec<String> {
    let meta: serde_json::Value = serde_json::from_str(&item.summary.meta_json).unwrap_or_default();
    let from_meta = meta["paths"].as_array().map(|arr| {
        arr.iter()
            .filter_map(|v| v.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    });
    match from_meta {
        Some(paths) if !paths.is_empty() => paths,
        _ => item
            .full_text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
    }
}

/// Joins one or more file paths with `\n` for plain-text "Copy file paths only" actions.
pub(crate) fn format_file_paths_for_copy(paths: &[String]) -> String {
    paths
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Counts how many entries in `PreparedPreview::file_entries` no longer exist on disk.
pub(crate) fn count_missing_file_entries(entries: &[(String, bool)]) -> usize {
    entries.iter().filter(|(_, exists)| !*exists).count()
}

/// Returns the logical pixel upper bound `(max_w, max_h)` for "Fit" image preview mode so
/// small images/icons are never upscaled past their native logical dimensions, while returning
/// `None` when image dimensions are unavailable so the canvas falls back to unconstrained contain.
pub(crate) fn image_fit_logical_cap(orig_w: u64, orig_h: u64) -> Option<(f32, f32)> {
    if orig_w == 0 || orig_h == 0 {
        return None;
    }
    Some(((orig_w as f32).max(1.0), (orig_h as f32).max(1.0)))
}

/// Computes the exact rendered logical dimensions of an image inside an available preview canvas
/// `(avail_w, avail_h)` under `ObjectFit::Contain` with the native-size cap enforced.
#[cfg(test)]
fn compute_image_fit_rendered_size(
    orig_w: u64,
    orig_h: u64,
    avail_w: f32,
    avail_h: f32,
) -> Option<(f32, f32)> {
    if avail_w <= 0.0 || avail_h <= 0.0 {
        return None;
    }
    let (cap_w, cap_h) = image_fit_logical_cap(orig_w, orig_h)?;
    let box_w = avail_w.min(cap_w);
    let box_h = avail_h.min(cap_h);
    let scale = (box_w / cap_w).min(box_h / cap_h).min(1.0);
    Some((cap_w * scale, cap_h * scale))
}

/// Renders the adaptive Liquid Glass image preview canvas well (`r=15`, strictly obeying
/// LESSONS #6 with zero hardcoded image dimensions) and the scrollable OCR white card (`r=14`,
/// strictly obeying LESSONS #5 4-state live capability probe).
pub(super) fn render_image_main(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let glass = props.glass;
    let image_preview = props.image_preview.clone();
    let actual_size = props.image_actual_size;
    let copied_badge = props.copied_badge;
    let native_ocr_tag = props.native_ocr_tag;
    let ocr_engine_available = props.ocr_engine_available;
    let ocr_running = props.ocr_running;
    let ui_scale = props.ui_scale;
    let (w, h) = prep.image_dims;
    let ocr_cb = Rc::clone(&callbacks.on_run_ocr);
    let copy_ocr_cb = Rc::clone(&callbacks.on_copy_snippet);
    let item_id = item.summary.id;
    let ocr_text = item.summary.ocr_text.trim().to_owned();
    let has_ocr = !ocr_text.is_empty();
    let ocr_char_count = ocr_text.chars().count();
    let ocr_copied = copied_badge == Some("img-copy-ocr-btn");

    let canvas_caption = if w > 0 && h > 0 {
        format!("{w} × {h} · PNG")
    } else {
        format!("PNG · {}", format_bytes(item.summary.byte_size))
    };

    let well_bg = if glass.is_dark {
        vertical_gradient(glass.card_bg_tinted, glass.card_bg_subtle)
    } else {
        vertical_gradient(rgba(0xF1F5_FCFF).into(), rgba(0xF7F4_FCFF).into())
    };
    let thumb_shadow = vec![BoxShadow {
        color: rgba(0x0A14_3838).into(),
        offset: point(px(0.0), px(8.0)),
        blur_radius: px(18.0),
        spread_radius: px(-4.0),
        inset: false,
    }];

    div()
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 10.0)))
        .child(
            div()
                .flex_1()
                .min_h(px(spx(ui_scale, 136.0)))
                .w_full()
                .min_w_0()
                .rounded(px(15.0))
                .bg(well_bg)
                .border_1()
                .border_color(glass.hairline_border)
                .pt(px(spx(ui_scale, 12.0)))
                .px(px(spx(ui_scale, 14.0)))
                .pb(px(spx(ui_scale, 9.0)))
                .flex()
                .flex_col()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 7.0)))
                .child(if let Some(decoded) = image_preview {
                    let mut image_el = img(ImageSource::Image(decoded))
                        .rounded(px(10.0))
                        .shadow(thumb_shadow);
                    if !actual_size {
                        image_el = image_el
                            .min_w_0()
                            .min_h_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain);
                        if let Some((cap_w, cap_h)) = image_fit_logical_cap(w, h) {
                            image_el = image_el.max_w(px(cap_w)).max_h(px(cap_h));
                        }
                        div()
                            .flex_1()
                            .w_full()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(image_el)
                            .into_any_element()
                    } else {
                        if w > 0 && h > 0 {
                            image_el = image_el.w(px(w as f32)).h(px(h as f32));
                        }
                        div()
                            .id("preview-img-actual-scroll")
                            .flex_1()
                            .w_full()
                            .min_w_0()
                            .min_h_0()
                            .overflow_scroll()
                            .flex()
                            .items_start()
                            .justify_center()
                            .child(image_el)
                            .into_any_element()
                    }
                } else {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(mono_font_family())
                        .text_size(px(spx(ui_scale, 11.0)))
                        .text_color(glass.text_muted)
                        .child(format!("PNG {w} × {h}"))
                        .into_any_element()
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .font_family(mono_font_family())
                        .text_size(px(spx(ui_scale, 10.0)))
                        .line_height(px(spx(ui_scale, 13.0)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_muted)
                        .child(canvas_caption),
                ),
        )
        .child(
            div()
                .w_full()
                .flex_shrink_0()
                .max_h(px(spx(ui_scale, 90.0)))
                .rounded(px(LayoutSpec::CARD_RADIUS))
                .bg(glass.card_bg)
                .border_1()
                .border_color(glass.hairline_border)
                .px(px(13.0))
                .py(px(9.5))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .overflow_hidden()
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
                                        .bg(with_alpha(palette.accent_purple, 0.12))
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(app_icon(
                                            AppIcon::Sparkles,
                                            10.0,
                                            palette.accent_purple,
                                        ))
                                        .child(
                                            div()
                                                .text_size(px(9.5))
                                                .line_height(px(13.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(palette.accent_purple)
                                                .child(format!("OCR · {native_ocr_tag}")),
                                        ),
                                )
                                .when(has_ocr, |el| {
                                    el.child(
                                        div()
                                            .text_size(px(10.0))
                                            .line_height(px(13.0))
                                            .text_color(glass.text_muted)
                                            .child(
                                                t!(
                                                    "preview.ocr_chars_offline",
                                                    count = ocr_char_count
                                                )
                                                .to_string(),
                                            ),
                                    )
                                }),
                        )
                        .child(if has_ocr {
                            let text_for_copy = ocr_text.clone();
                            div()
                                .id("img-copy-ocr-btn")
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(if ocr_copied {
                                    glass.status_green_bg
                                } else {
                                    glass.recessed_track_bg
                                })
                                .hover(|s| {
                                    if ocr_copied {
                                        s
                                    } else {
                                        s.bg(glass.row_hover_bg)
                                    }
                                })
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(ui_weight_bold())
                                .text_color(if ocr_copied {
                                    glass.status_green_text
                                } else {
                                    glass.text_body
                                })
                                .on_click(move |_, _, cx| {
                                    copy_ocr_cb(
                                        SharedString::from("img-copy-ocr-btn"),
                                        text_for_copy.clone(),
                                        cx,
                                    )
                                })
                                .child(if ocr_copied {
                                    format!("{} ✓", t!("preview.copied"))
                                } else {
                                    t!("preview.ocr_copy").to_string()
                                })
                                .into_any_element()
                        } else if ocr_running {
                            div()
                                .id("img-ocr-running-chip")
                                .px(px(9.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(with_alpha(palette.accent_purple, 0.12))
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent_purple)
                                .child(t!("preview.ocr_running").to_string())
                                .into_any_element()
                        } else if !ocr_engine_available {
                            div()
                                .id("img-ocr-unavailable-chip")
                                .px(px(9.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(palette.accent_amber_soft)
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent_amber)
                                .child(t!("preview.ocr_unavailable_badge").to_string())
                                .into_any_element()
                        } else {
                            div()
                                .id("img-run-ocr-btn")
                                .cursor_pointer()
                                .px(px(9.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(glass.recessed_track_bg)
                                .hover(|s| s.bg(glass.row_hover_bg))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.text_body)
                                .on_click(move |_, _, _| ocr_cb(item_id))
                                .child(app_icon(AppIcon::ScanText, 10.5, glass.text_secondary))
                                .child(t!("preview.ocr_run").to_string())
                                .into_any_element()
                        }),
                )
                .child(
                    div()
                        .id("img-ocr-text-scroll")
                        .w_full()
                        .max_h(px(48.0))
                        .overflow_y_scroll()
                        .text_size(px(11.5))
                        .line_height(px(16.0))
                        .text_color(if has_ocr {
                            glass.text_body
                        } else if ocr_running {
                            palette.accent_purple
                        } else if !ocr_engine_available {
                            palette.accent_amber
                        } else {
                            glass.text_muted
                        })
                        .child(if has_ocr {
                            ocr_text
                        } else if ocr_running {
                            t!("preview.ocr_running").to_string()
                        } else if !ocr_engine_available {
                            t!("preview.ocr_unavailable").to_string()
                        } else {
                            t!("preview.ocr_empty").to_string()
                        }),
                ),
        )
        .into_any_element()
}

/// Renders the file list preview inside a Liquid Glass card (`r=14`), dimming missing/moved
/// paths with an explicit status hint badge while preserving click-to-copy-path functionality.
pub(super) fn render_files_main(
    prep: &PreparedPreview,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    glass: &GlassTokens,
    on_copy_snippet: &SnippetCopyAction,
    on_reveal_file: &StringAction,
) -> AnyElement {
    let missing_count = count_missing_file_entries(&prep.file_entries);
    let mut list = div()
        .id("preview-files-scroll")
        .size_full()
        .rounded(px(LayoutSpec::CARD_RADIUS))
        .bg(glass.card_bg)
        .border_1()
        .border_color(glass.hairline_border)
        .p(px(9.0))
        .flex()
        .flex_col()
        .gap(px(5.0))
        .overflow_y_scroll();

    if missing_count > 0 {
        list = list.child(
            div()
                .w_full()
                .flex_shrink_0()
                .rounded(px(10.0))
                .bg(palette.accent_amber_soft)
                .border_1()
                .border_color(with_alpha(palette.accent_amber, 0.25))
                .px(px(10.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .size(px(6.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(palette.accent_amber),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.0))
                        .line_height(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_amber)
                        .truncate()
                        .child(
                            t!("preview.missing_files_summary", count = missing_count).to_string(),
                        ),
                ),
        );
    }

    for (idx, (path, exists)) in prep.file_entries.iter().enumerate() {
        let exists = *exists;
        let cb = Rc::clone(on_copy_snippet);
        let reveal_cb = Rc::clone(on_reveal_file);
        let path_copy = path.clone();
        let path_reveal = path.clone();
        let row_key = SharedString::from(format!("file-row-{idx}"));
        let row_key_click = row_key.clone();
        let show_copied = copied_badge == Some(row_key.as_ref());
        list = list.child(
            div()
                .id(row_key)
                .cursor_pointer()
                .w_full()
                .flex_shrink_0()
                .rounded(px(10.0))
                .bg(if show_copied {
                    glass.status_green_bg
                } else if exists {
                    glass.card_bg_subtle
                } else {
                    glass.recessed_dock_bg
                })
                .border_1()
                .border_color(glass.hairline_border)
                .when(!exists && !show_copied, |el| el.opacity(0.68))
                .hover(|s| {
                    if show_copied {
                        s
                    } else {
                        s.bg(glass.row_hover_bg)
                    }
                })
                .px(px(10.0))
                .py(px(6.0))
                .on_click(move |_, _, cx| cb(row_key_click.clone(), path_copy.clone(), cx))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .px(px(7.0))
                        .py(px(1.5))
                        .rounded_full()
                        .bg(if exists {
                            glass.status_green_bg
                        } else {
                            palette.accent_amber_soft
                        })
                        .font_family(mono_font_family())
                        .text_size(px(9.0))
                        .line_height(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(if exists {
                            glass.status_green_text
                        } else {
                            palette.accent_amber
                        })
                        .child(if exists {
                            "FILE".to_owned()
                        } else {
                            t!("preview.missing_file").to_string()
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .text_color(if exists {
                            glass.text_body
                        } else {
                            glass.text_muted
                        })
                        .truncate()
                        .child(path.clone()),
                )
                .when(show_copied, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(10.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.status_green_text)
                            .child(format!("{} ✓", t!("preview.copied"))),
                    )
                })
                .when(!exists && !show_copied, |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(glass.recessed_track_bg)
                            .text_size(px(9.0))
                            .line_height(px(12.0))
                            .text_color(glass.text_muted)
                            .child(t!("preview.missing_file_hint").to_string()),
                    )
                })
                .when(exists && !show_copied, |el| {
                    el.child(
                        div()
                            .id(SharedString::from(format!("file-reveal-{idx}")))
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(glass.recessed_track_bg)
                            .hover(|s| s.bg(glass.accent_soft_bg).text_color(glass.accent_text))
                            .text_size(px(9.5))
                            .line_height(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_secondary)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                reveal_cb(path_reveal.clone());
                            })
                            .child(t!("preview.reveal_file").to_string()),
                    )
                }),
        );
    }

    list.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipboardx_model::{ClipItemId, ClipKind, ClipSummary, SmartSubtype};

    #[test]
    fn image_fit_preview_scales_dynamically_with_container_without_upscaling_small_images() {
        let compact = compute_image_fit_rendered_size(1920, 1080, 354.0, 150.0);
        let tiled = compute_image_fit_rendered_size(1920, 1080, 1200.0, 720.0);
        assert!(compact.is_some() && tiled.is_some());
        if let (Some((cw, ch)), Some((tw, th))) = (compact, tiled) {
            assert!((ch - 150.0).abs() < 0.01);
            assert!((cw / ch - 1920.0 / 1080.0).abs() < 0.01);
            assert!((tw - 1200.0).abs() < 0.01);
            assert!((th - 675.0).abs() < 0.01);
            assert!(tw > 340.0 && th > 134.0);
        }

        assert_eq!(
            compute_image_fit_rendered_size(1920, 1080, 2560.0, 1440.0),
            Some((1920.0, 1080.0))
        );
        assert_eq!(image_fit_logical_cap(48, 48), Some((48.0, 48.0)));
        assert_eq!(
            compute_image_fit_rendered_size(48, 48, 900.0, 600.0),
            Some((48.0, 48.0))
        );

        let portrait = compute_image_fit_rendered_size(200, 800, 354.0, 150.0);
        assert!(portrait.is_some());
        if let Some((pw, ph)) = portrait {
            assert!((ph - 150.0).abs() < 0.01);
            assert!((pw - 37.5).abs() < 0.01);
        }

        assert_eq!(image_fit_logical_cap(0, 100), None);
        assert_eq!(image_fit_logical_cap(100, 0), None);
        assert_eq!(image_fit_logical_cap(0, 0), None);
    }

    #[test]
    fn file_path_extraction_copy_join_and_missing_count_behave_deterministically() {
        let item = ClipItem {
            summary: ClipSummary {
                id: ClipItemId(12),
                kind: ClipKind::Files,
                subtype: SmartSubtype::Plain,
                content_hash: "files".to_owned(),
                preview_text: "a.txt".to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                source_app_name: None,
                byte_size: 0,
                is_pinned: false,
                pin_order: None,
                group_id: None,
                created_at_ms: 0,
                updated_at_ms: 0,
                use_count: 1,
                thumb_ref: None,
                detected_lang: None,
                meta_json: r#"{"paths":["/tmp/one.txt","  /tmp/two.rs  ",""]}"#.to_owned(),
                match_snippet: None,
            },
            full_text: "/fallback/ignored.txt".to_owned(),
            payload_inline: None,
            blob_ref: None,
        };
        let paths = extract_file_paths_from_item(&item);
        assert_eq!(paths, vec!["/tmp/one.txt", "/tmp/two.rs"]);
        assert_eq!(
            format_file_paths_for_copy(&paths),
            "/tmp/one.txt\n/tmp/two.rs"
        );

        let entries = vec![
            ("/existing/a.txt".to_owned(), true),
            ("/missing/b.txt".to_owned(), false),
            ("/missing/c.txt".to_owned(), false),
        ];
        assert_eq!(count_missing_file_entries(&entries), 2);
    }
}
