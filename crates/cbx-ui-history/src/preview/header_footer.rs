//! Top metadata strip and contextual utility chips for [`super::render_preview_card`].

use std::rc::Rc;

use cbx_domain::{ClipItem, ClipKind, DsRadius, DsType, SmartSubtype};
use cbx_engine::format_bytes;
use cbx_ui_primitives::{
    AppIcon, COMPACT_TOOLTIP_SHOW_DELAY, ThemePalette, app_icon, build_compact_tooltip,
    inter_font_family, reset_blind_drag_click_guard, spx, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, MouseButton, SharedString, div, px};

use cbx_runtime::i18n::is_zh_locale;
use cbx_ui_core::formatting::format_relative_time;
use cbx_ui_core::platform_bridge::ui_weight_bold;

use super::media_file::format_file_paths_for_copy;
use super::{MAX_PREVIEW_TEXT_BYTES, PreparedPreview, PreviewCallbacks, PreviewRenderProps};

fn render_top_utility_chip(
    id: &'static str,
    label: String,
    active_copied: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let shadows = palette.segmented_pill_shadows();
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .px(px(spx(ui_scale, 7.0)))
        .py(px(spx(ui_scale, 2.0)))
        .rounded(px(spx(ui_scale, DsRadius::PILL)))
        .bg(if active_copied {
            palette.accent_green_soft
        } else {
            palette.bg_subcard
        })
        .when(!active_copied, |el| el.shadow(shadows))
        .hover(|s| s.opacity(0.86))
        .text_size(px(spx(ui_scale, DsType::CAPTION_PX)))
        .line_height(px(spx(ui_scale, DsType::CAPTION_LH)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active_copied {
            palette.accent_green_ink
        } else {
            palette.text_secondary
        })
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |_, _, cx| {
            if !was_blind_drag_consumed() {
                on_click(cx);
            }
        })
        .child(label)
        .into_any_element()
}

fn render_url_top_meta_bar(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> Option<AnyElement> {
    let summary = &item.summary;
    if !matches!(summary.kind, ClipKind::Text | ClipKind::RichText)
        || summary.subtype != SmartSubtype::Url
    {
        return None;
    }
    let ui_scale = props.ui_scale;
    let source = summary.source_app_name.as_deref().unwrap_or("System");
    let time_str = format_relative_time(summary.updated_at_ms);
    let size_bytes = format_bytes(summary.byte_size);

    let is_https = item
        .full_text
        .trim()
        .to_ascii_lowercase()
        .starts_with("https:");
    let (dot_bg, proto_fg, proto_text) = if is_https {
        (palette.accent_green, palette.accent_green_ink, "HTTPS")
    } else {
        (palette.accent_blue, palette.accent_blue_ink, "HTTP")
    };
    let stripped_count = prep.semantic.stripped_tracking_params.len();
    let jump_chip = props.show_jump_to_timeline.then(|| {
        let jump_cb = Rc::clone(&callbacks.on_jump_to_timeline);
        let jump_id = summary.id;
        div()
            .id("top-jump-timeline-chip")
            .debug_selector(|| "top-jump-timeline-chip".to_owned())
            .cursor_pointer()
            .px(px(spx(ui_scale, 6.0)))
            .py(px(spx(ui_scale, 2.0)))
            .rounded(px(spx(ui_scale, DsRadius::MICRO_BTN)))
            .bg(palette.accent_blue_soft)
            .hover(|s| s.opacity(0.86))
            .text_size(px(spx(ui_scale, DsType::MICRO_PX)))
            .line_height(px(spx(ui_scale, DsType::MICRO_LH)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent_blue_ink)
            .on_mouse_down(MouseButton::Left, |_, _, _| {
                reset_blind_drag_click_guard();
            })
            .on_click(move |_, win, cx| {
                if !was_blind_drag_consumed() {
                    jump_cb(jump_id, win, cx);
                }
            })
            .child(cbx_runtime::t!("preview.jump_to_timeline").to_string())
    });
    Some(
        div()
            .w_full()
            .h(px(spx(ui_scale, 16.0)))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(ui_scale, 8.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 6.0)))
                    .child(
                        div()
                            .size(px(spx(ui_scale, 6.0)))
                            .rounded_full()
                            .bg(dot_bg)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(inter_font_family())
                            .text_size(px(spx(ui_scale, DsType::MICRO_PX)))
                            .line_height(px(spx(ui_scale, DsType::MICRO_LH)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(proto_fg)
                            .child(proto_text),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(spx(ui_scale, DsType::CAPTION_PX)))
                            .line_height(px(spx(ui_scale, DsType::CAPTION_LH)))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(palette.text_muted)
                            .child(format!("· {size_bytes} · {source} · {time_str}")),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 4.0)))
                    .when_some(jump_chip, |el, chip| el.child(chip))
                    .when(stripped_count > 0, |el| {
                        el.child(
                            div()
                                .px(px(spx(ui_scale, 6.0)))
                                .py(px(spx(ui_scale, 2.0)))
                                .rounded(px(spx(ui_scale, DsRadius::MICRO_BTN)))
                                .bg(palette.accent_blue_soft)
                                .text_size(px(spx(ui_scale, DsType::MICRO_PX)))
                                .line_height(px(spx(ui_scale, DsType::MICRO_LH)))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent_blue_ink)
                                .child(
                                    cbx_runtime::t!(
                                        "preview.url_tracking_cleaned_pill",
                                        count = stripped_count
                                    )
                                    .to_string(),
                                ),
                        )
                    }),
            )
            .into_any_element(),
    )
}

fn render_image_top_utility_chip(
    item: &ClipItem,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> Option<AnyElement> {
    let summary = &item.summary;
    let ui_scale = props.ui_scale;
    let copied_badge = props.copied_badge;
    let image_actual_size = props.image_actual_size;
    let zh = is_zh_locale();

    let set_fit_cb = Rc::clone(&callbacks.on_set_image_fit_mode);
    let toggle_cb = Rc::clone(&callbacks.on_toggle_image_scale);
    let save_cb = Rc::clone(&callbacks.on_save_image);
    let img_id = summary.id;
    let img_saved = copied_badge == Some("top-img-save-chip");
    let fit_active = !image_actual_size;
    let zoom_pct = (props.image_zoom_factor * 100.0).round() as u32;
    let fit_label = if zh {
        "适应窗口".to_owned()
    } else {
        cbx_runtime::t!("preview.fit_scale").to_string()
    };
    let actual_label = if image_actual_size && zoom_pct != 100 {
        format!("{zoom_pct}%")
    } else {
        cbx_runtime::t!("preview.actual_scale").to_string()
    };
    let save_label = if img_saved {
        format!("{} ✓", cbx_runtime::t!("settings.saved"))
    } else {
        cbx_runtime::t!("preview.save_png").to_string()
    };
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(spx(ui_scale, 4.0)))
            .child(
                div()
                    .id("top-img-fit-chip")
                    .debug_selector(|| "top-img-fit-chip".to_owned())
                    .cursor_pointer()
                    .px(px(spx(ui_scale, 7.5)))
                    .py(px(spx(ui_scale, 3.0)))
                    .rounded(px(spx(ui_scale, 6.0)))
                    .bg(if fit_active {
                        palette.accent_blue_soft
                    } else {
                        palette.bg_control_secondary
                    })
                    .hover(|s| s.opacity(0.86))
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(if fit_active {
                        ui_weight_bold()
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if fit_active {
                        palette.accent_blue
                    } else {
                        palette.text_secondary
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(move |_, _, cx| {
                        if !was_blind_drag_consumed() {
                            set_fit_cb(false, cx);
                        }
                    })
                    .child(fit_label),
            )
            .child(
                div()
                    .id("top-img-scale-chip")
                    .debug_selector(|| "top-img-scale-chip".to_owned())
                    .cursor_pointer()
                    .px(px(spx(ui_scale, 7.5)))
                    .py(px(spx(ui_scale, 3.0)))
                    .rounded(px(spx(ui_scale, 6.0)))
                    .bg(if image_actual_size {
                        palette.accent_blue_soft
                    } else {
                        palette.bg_control_secondary
                    })
                    .hover(|s| s.opacity(0.86))
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .font_weight(if image_actual_size {
                        ui_weight_bold()
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if image_actual_size {
                        palette.accent_blue
                    } else {
                        palette.text_secondary
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click({
                        let set_actual_cb = Rc::clone(&callbacks.on_set_image_fit_mode);
                        move |_, _, cx| {
                            if !was_blind_drag_consumed() {
                                if image_actual_size && zoom_pct != 100 {
                                    set_actual_cb(true, cx);
                                } else {
                                    toggle_cb(cx);
                                }
                            }
                        }
                    })
                    .child(actual_label),
            )
            .child(render_top_utility_chip(
                "top-img-save-chip",
                save_label,
                img_saved,
                ui_scale,
                palette,
                move |cx| save_cb(img_id, cx),
            ))
            .into_any_element(),
    )
}

fn render_text_top_utility_chips(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> Option<AnyElement> {
    let summary = &item.summary;
    let ui_scale = props.ui_scale;
    let copied_badge = props.copied_badge;
    let zh = is_zh_locale();

    let mut text_chips: Vec<AnyElement> = Vec::new();
    if summary.has_derived_text() {
        let restore_cb = Rc::clone(&callbacks.on_restore_original);
        let restore_id = summary.id;
        text_chips.push(
            div()
                .id("top-restore-original-chip")
                .debug_selector(|| "top-restore-original-chip".to_owned())
                .cursor_pointer()
                .px(px(spx(ui_scale, 8.0)))
                .py(px(spx(ui_scale, 3.0)))
                .rounded(px(spx(ui_scale, 6.0)))
                .bg(palette.accent_amber_soft)
                .hover(|s| s.opacity(0.86))
                .text_size(px(spx(ui_scale, 10.0)))
                .line_height(px(spx(ui_scale, 14.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.accent_amber_ink)
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
                .on_click(move |_, win, cx| {
                    if !was_blind_drag_consumed() {
                        restore_cb(restore_id, win, cx);
                    }
                })
                .child(cbx_runtime::t!("editor.restore_original").to_string())
                .into_any_element(),
        );
    }
    if matches!(
        summary.subtype,
        SmartSubtype::Plain | SmartSubtype::Code | SmartSubtype::Json | SmartSubtype::Base64
    ) {
        let ext_cb = Rc::clone(&callbacks.on_open_external_editor);
        let ext_id = summary.id;
        text_chips.push(render_top_utility_chip(
            "top-open-external-editor-chip",
            cbx_runtime::t!("editor.open_external").to_string(),
            false,
            ui_scale,
            palette,
            move |_| ext_cb(ext_id),
        ));
    }

    if matches!(summary.subtype, SmartSubtype::Json | SmartSubtype::Code) {
        if let Some(minified) = prep.json_minified.clone() {
            let cb_min = Rc::clone(&callbacks.on_copy_snippet);
            let min_copied = copied_badge == Some("top-json-minify-chip");
            let min_label = if min_copied {
                format!("{} ✓", cbx_runtime::t!("preview.copied"))
            } else if zh {
                "压缩".to_owned()
            } else {
                "Minify".to_owned()
            };
            text_chips.push(render_top_utility_chip(
                "top-json-minify-chip",
                min_label,
                min_copied,
                ui_scale,
                palette,
                move |cx| {
                    cb_min(
                        SharedString::from("top-json-minify-chip"),
                        minified.clone(),
                        cx,
                    )
                },
            ));
        }
        let cb = Rc::clone(&callbacks.on_copy_snippet);
        let text = if item.full_text.len() > MAX_PREVIEW_TEXT_BYTES {
            item.full_text.clone()
        } else {
            prep.code_formatted.clone()
        };
        let show_copied = copied_badge == Some("top-code-copy-chip");
        let copy_label = if show_copied {
            format!("{} ✓", cbx_runtime::t!("preview.copied"))
        } else if summary.subtype == SmartSubtype::Json {
            cbx_runtime::t!("preview.copy_formatted").to_string()
        } else {
            cbx_runtime::t!("preview.copy").to_string()
        };
        text_chips.push(render_top_utility_chip(
            "top-code-copy-chip",
            copy_label,
            show_copied,
            ui_scale,
            palette,
            move |cx| cb(SharedString::from("top-code-copy-chip"), text.clone(), cx),
        ));
    }

    Some(
        div()
            .flex()
            .items_center()
            .gap(px(spx(ui_scale, 4.0)))
            .children(text_chips)
            .into_any_element(),
    )
}

fn render_files_top_utility_chip(
    _item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> Option<AnyElement> {
    let ui_scale = props.ui_scale;
    let copied_badge = props.copied_badge;

    let paths: Vec<String> = prep.file_entries.iter().map(|(p, _)| p.clone()).collect();
    if paths.is_empty() {
        None
    } else {
        let cb = Rc::clone(&callbacks.on_copy_snippet);
        let joined = format_file_paths_for_copy(&paths);
        let show_copied = copied_badge == Some("top-files-copy-paths");
        let label = if show_copied {
            format!("{} ✓", cbx_runtime::t!("preview.copied"))
        } else {
            cbx_runtime::t!("preview.copy_paths").to_string()
        };
        Some(render_top_utility_chip(
            "top-files-copy-paths",
            label,
            show_copied,
            ui_scale,
            palette,
            move |cx| {
                cb(
                    SharedString::from("top-files-copy-paths"),
                    joined.clone(),
                    cx,
                )
            },
        ))
    }
}

fn top_jump_timeline_chip(
    item: &ClipItem,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> Option<AnyElement> {
    let summary = &item.summary;
    let ui_scale = props.ui_scale;
    props.show_jump_to_timeline.then(|| {
        let jump_cb = Rc::clone(&callbacks.on_jump_to_timeline);
        let jump_id = summary.id;
        div()
            .id("top-jump-timeline-chip")
            .debug_selector(|| "top-jump-timeline-chip".to_owned())
            .cursor_pointer()
            .px(px(spx(ui_scale, 7.5)))
            .py(px(spx(ui_scale, 3.0)))
            .rounded(px(spx(ui_scale, 6.0)))
            .bg(palette.accent_blue_soft)
            .hover(|s| s.opacity(0.86))
            .flex()
            .items_center()
            .gap(px(spx(ui_scale, 3.5)))
            .text_size(px(spx(ui_scale, 10.0)))
            .line_height(px(spx(ui_scale, 14.0)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent_blue)
            .on_mouse_down(MouseButton::Left, |_, _, _| {
                reset_blind_drag_click_guard();
            })
            .on_click(move |_, win, cx| {
                if !was_blind_drag_consumed() {
                    jump_cb(jump_id, win, cx);
                }
            })
            .child(app_icon(
                AppIcon::Clock,
                spx(ui_scale, 10.5),
                palette.accent_blue,
            ))
            .child(cbx_runtime::t!("preview.jump_to_timeline").to_string())
            .into_any_element()
    })
}

fn top_type_pill_text(item: &ClipItem, prep: &PreparedPreview, zh: bool) -> String {
    let summary = &item.summary;
    match summary.kind {
        ClipKind::Image => format!("{} · PNG", cbx_runtime::t!("filter.image")),
        ClipKind::Files => cbx_runtime::t!("filter.files").to_string(),
        ClipKind::Text | ClipKind::RichText => match summary.subtype {
            SmartSubtype::Color => "COLOR · WCAG".to_owned(),
            SmartSubtype::Url => "URL".to_owned(),
            SmartSubtype::Jwt => {
                let alg = prep.jwt_parts.as_ref().map_or("HS256", |j| j.alg.as_str());
                format!("JWT · {alg}")
            }
            SmartSubtype::Json => {
                let suffix = if zh { "行" } else { "lines" };
                format!("JSON · {} {suffix}", prep.code_total_lines)
            }
            SmartSubtype::Code => {
                let lang = summary.detected_lang.as_deref().unwrap_or("Code");
                let suffix = if zh { "行" } else { "lines" };
                format!("{lang} · {} {suffix}", prep.code_total_lines)
            }
            SmartSubtype::Timestamp => "UNIX · TIME".to_owned(),
            SmartSubtype::Base64 => "BASE64".to_owned(),
            SmartSubtype::Plain => {
                if summary.kind == ClipKind::RichText {
                    "RTF".to_owned()
                } else {
                    cbx_runtime::t!("filter.text").to_string()
                }
            }
        },
    }
}

fn top_meta_summary(item: &ClipItem, prep: &PreparedPreview) -> String {
    let summary = &item.summary;
    let source = summary.source_app_name.as_deref().unwrap_or("System");
    let time_str = format_relative_time(summary.updated_at_ms);
    let size_bytes = format_bytes(summary.byte_size);
    if let Some(file) = &prep.file_image {
        let file_size = format_bytes(file.byte_len);
        format!(
            "{} × {} · {file_size} · {source} · {time_str}",
            file.width, file.height
        )
    } else {
        match summary.kind {
            ClipKind::Image => {
                let (w, h) = prep.image_dims;
                if w > 0 && h > 0 {
                    format!("{w} × {h} · {size_bytes} · {time_str}")
                } else {
                    format!("{size_bytes} · {time_str}")
                }
            }
            _ => format!("{size_bytes} · {source} · {time_str}"),
        }
    }
}

fn combine_top_right_chips(
    jump_timeline_chip: Option<AnyElement>,
    utility_chip: Option<AnyElement>,
    ui_scale: f32,
) -> Option<AnyElement> {
    match (jump_timeline_chip, utility_chip) {
        (Some(jump_chip), Some(util_chip)) => Some(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 4.0)))
                .child(jump_chip)
                .child(util_chip)
                .into_any_element(),
        ),
        (Some(jump_chip), None) => Some(div().flex_shrink_0().child(jump_chip).into_any_element()),
        (None, Some(util_chip)) => Some(div().flex_shrink_0().child(util_chip).into_any_element()),
        (None, None) => None,
    }
}

/// Renders the lightweight top metadata strip of the right preview island.
pub(super) fn render_clean_top_meta(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let ui_scale = props.ui_scale;
    let group_name = props.group_name;
    let summary = &item.summary;
    let alias_trimmed = summary.alias.trim();
    let has_alias = !alias_trimmed.is_empty();

    // Lightweight URL top metadata bar: status dot + protocol + `· size · source · time` + cleaned pill.
    if let Some(url_meta) = render_url_top_meta_bar(item, prep, props, palette, callbacks) {
        return url_meta;
    }

    let zh = is_zh_locale();
    let type_pill_text = top_type_pill_text(item, prep, zh);

    let (_, type_tone) = summary.type_badge();
    let (pill_bg, pill_fg) = palette.badge_tone_colors(type_tone);

    let meta_summary = top_meta_summary(item, prep);

    let on_group = Rc::clone(&callbacks.on_edit_group);

    let utility_chip: Option<AnyElement> = match summary.kind {
        ClipKind::Image => render_image_top_utility_chip(item, props, palette, callbacks),
        ClipKind::Text | ClipKind::RichText => {
            render_text_top_utility_chips(item, prep, props, palette, callbacks)
        }
        ClipKind::Files => render_files_top_utility_chip(item, prep, props, palette, callbacks),
    };

    let jump_timeline_chip = top_jump_timeline_chip(item, props, palette, callbacks);
    let right_chips = combine_top_right_chips(jump_timeline_chip, utility_chip, ui_scale);

    let top_row = div()
        .w_full()
        .h(px(spx(ui_scale, 20.0)))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 8.0)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 6.0)))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(spx(ui_scale, 8.0)))
                        .py(px(spx(ui_scale, 3.0)))
                        .rounded(px(spx(ui_scale, 6.0)))
                        .bg(pill_bg)
                        .text_size(px(spx(ui_scale, 10.0)))
                        .line_height(px(spx(ui_scale, 14.0)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pill_fg)
                        .child(type_pill_text),
                )
                .when(summary.has_derived_text(), |el| {
                    el.child(
                        div()
                            .id("meta-derived-badge")
                            .debug_selector(|| "meta-derived-badge".to_owned())
                            .flex_shrink_0()
                            .px(px(spx(ui_scale, 7.0)))
                            .py(px(spx(ui_scale, 3.0)))
                            .rounded(px(spx(ui_scale, 6.0)))
                            .bg(palette.accent_amber_soft)
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_amber_ink)
                            .child(cbx_runtime::t!("editor.derived_badge").to_string()),
                    )
                })
                .when_some(group_name, |el, gname| {
                    let cb = Rc::clone(&on_group);
                    el.child(
                        div()
                            .id("meta-group-tag")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(spx(ui_scale, 8.0)))
                            .py(px(spx(ui_scale, 3.0)))
                            .rounded(px(spx(ui_scale, 6.0)))
                            .bg(palette.accent_blue_soft)
                            .hover(|s| s.opacity(0.88))
                            .text_size(px(spx(ui_scale, 10.0)))
                            .line_height(px(spx(ui_scale, 14.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_blue)
                            .on_click(move |_, win, cx| cb(win, cx))
                            .child(gname.to_owned()),
                    )
                })
                .when(has_alias, |el| {
                    el.child(
                        div()
                            .text_size(px(spx(ui_scale, 11.0)))
                            .line_height(px(spx(ui_scale, 15.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(alias_trimmed.to_owned()),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(spx(ui_scale, 10.5)))
                        .line_height(px(spx(ui_scale, 14.0)))
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(meta_summary),
                ),
        )
        .when_some(right_chips, |el, chips| el.child(chips));

    let is_masked_sensitive = props.mask_sensitive
        && !props.reveal_sensitive
        && prep.semantic.sensitive.is_some()
        && summary.subtype != SmartSubtype::Jwt;
    let Some(source_title) = (!is_masked_sensitive)
        .then_some(prep.source_window_title.as_deref())
        .flatten()
    else {
        return top_row.into_any_element();
    };

    let tooltip_label: SharedString = source_title.to_owned().into();
    let tooltip_palette = palette.clone();
    div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 4.0)))
        .child(top_row)
        .child(
            div()
                .id("preview-source-window-title")
                .debug_selector(|| "preview-source-window-title".to_owned())
                .w_full()
                .h(px(spx(ui_scale, 16.0)))
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 5.0)))
                .min_w_0()
                .tooltip_show_delay(COMPACT_TOOLTIP_SHOW_DELAY)
                .tooltip(move |_, cx| {
                    build_compact_tooltip(
                        tooltip_label.clone(),
                        None,
                        ui_scale,
                        tooltip_palette.clone(),
                        cx,
                    )
                })
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(spx(ui_scale, 5.0)))
                        .py(px(spx(ui_scale, 1.0)))
                        .rounded(px(spx(ui_scale, 4.0)))
                        .bg(palette.bg_control_secondary)
                        .text_size(px(spx(ui_scale, 9.0)))
                        .line_height(px(spx(ui_scale, 12.0)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_muted)
                        .child(cbx_runtime::t!("preview.source_window").to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(spx(ui_scale, 10.0)))
                        .line_height(px(spx(ui_scale, 14.0)))
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(source_title.to_owned()),
                ),
        )
        .into_any_element()
}
