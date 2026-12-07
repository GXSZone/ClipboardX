//! Top metadata strip, utility copy/zoom/export chips, and bottom action bar for [`super::render_preview_card`].

use std::rc::Rc;

use cbx_engine::format_bytes;
use cbx_model::{ClipItem, ClipKind, SmartSubtype};
use cbx_ui_primitives::{ThemePalette, spx};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, SharedString, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::media_file::format_file_paths_for_copy;
use super::{
    MAX_PREVIEW_TEXT_BYTES, PreparedPreview, PreviewCallbacks, PreviewRenderProps, WindowAction,
    format_relative_time,
};

fn render_top_utility_chip(
    id: &'static str,
    label: String,
    active_copied: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(5.0))
        .bg(if active_copied {
            palette.accent_green_soft
        } else {
            palette.bg_elevated
        })
        .hover(|s| {
            if active_copied {
                s
            } else {
                s.bg(palette.bg_hover)
            }
        })
        .text_size(px(9.0))
        .line_height(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if active_copied {
            palette.accent_green
        } else {
            palette.text_secondary
        })
        .on_click(move |_, _, cx| on_click(cx))
        .child(label)
        .into_any_element()
}

/// Renders the top metadata header with type indicator, title/alias, group tag, and utility action.
pub(super) fn render_clean_top_meta(
    item: &ClipItem,
    prep: &PreparedPreview,
    props: &PreviewRenderProps<'_>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let group_name = props.group_name;
    let image_actual_size = props.image_actual_size;
    let copied_badge = props.copied_badge;
    let summary = &item.summary;
    let source = summary.source_app_name.as_deref().unwrap_or("System");
    let alias_trimmed = summary.alias.trim();
    let has_alias = !alias_trimmed.is_empty();

    let (kind_label, dot_color) = match summary.kind {
        ClipKind::Image => (crate::t!("filter.image").to_string(), palette.accent_purple),
        ClipKind::Files => (
            crate::t!("filter.files").to_string(),
            palette.text_secondary,
        ),
        ClipKind::Text | ClipKind::RichText => match summary.subtype {
            SmartSubtype::Color => (crate::t!("filter.color").to_string(), palette.accent_blue),
            SmartSubtype::Url => ("链接".to_owned(), palette.accent_blue),
            SmartSubtype::Jwt => ("JWT 令牌".to_owned(), palette.accent_amber),
            SmartSubtype::Json => ("JSON".to_owned(), palette.accent_green),
            SmartSubtype::Code => (crate::t!("filter.code").to_string(), palette.accent_purple),
            SmartSubtype::Timestamp => ("时间戳".to_owned(), palette.accent_amber),
            SmartSubtype::Base64 => ("Base64".to_owned(), palette.accent_purple),
            SmartSubtype::Plain => (crate::t!("filter.text").to_string(), palette.accent_blue),
        },
    };
    let time_str = format_relative_time(summary.updated_at_ms);
    let size_metric = match summary.kind {
        ClipKind::Text | ClipKind::RichText
            if matches!(summary.subtype, SmartSubtype::Json | SmartSubtype::Code) =>
        {
            format!("{} 行", prep.code_total_lines)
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
            let scale_label = if image_actual_size {
                crate::t!("preview.actual_scale").to_string()
            } else {
                crate::t!("preview.fit_scale").to_string()
            };
            let save_label = if img_saved {
                format!("{} ✓", crate::t!("settings.saved"))
            } else {
                crate::t!("preview.save_png").to_string()
            };
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(render_top_utility_chip(
                        "top-img-scale-chip",
                        scale_label,
                        false,
                        palette,
                        move |cx| toggle_cb(cx),
                    ))
                    .child(render_top_utility_chip(
                        "top-img-save-chip",
                        save_label,
                        img_saved,
                        palette,
                        move |cx| save_cb(img_id, cx),
                    ))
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
                let copy_label = if show_copied {
                    format!("{} ✓", crate::t!("preview.copied"))
                } else if summary.subtype == SmartSubtype::Json {
                    crate::t!("preview.copy_formatted").to_string()
                } else {
                    crate::t!("preview.copy").to_string()
                };
                let formatted_chip = render_top_utility_chip(
                    "top-code-copy-chip",
                    copy_label,
                    show_copied,
                    palette,
                    move |cx| cb(SharedString::from("top-code-copy-chip"), text.clone(), cx),
                );
                if let Some(minified) = prep.json_minified.clone() {
                    let cb_min = Rc::clone(&callbacks.on_copy_snippet);
                    let min_copied = copied_badge == Some("top-json-minify-chip");
                    let is_zh = crate::i18n::current_locale()
                        .to_ascii_lowercase()
                        .starts_with("zh");
                    let min_label = if min_copied {
                        format!("{} ✓", crate::t!("preview.copied"))
                    } else if is_zh {
                        "压缩".to_owned()
                    } else {
                        "Minify".to_owned()
                    };
                    Some(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(render_top_utility_chip(
                                "top-json-minify-chip",
                                min_label,
                                min_copied,
                                palette,
                                move |cx| {
                                    cb_min(
                                        SharedString::from("top-json-minify-chip"),
                                        minified.clone(),
                                        cx,
                                    )
                                },
                            ))
                            .child(formatted_chip)
                            .into_any_element(),
                    )
                } else {
                    Some(formatted_chip)
                }
            }
            SmartSubtype::Url => {
                let cb = Rc::clone(&callbacks.on_copy_snippet);
                let clean = prep.url_clean.clone();
                let show_copied = copied_badge == Some("top-url-clean-chip");
                let label = if show_copied {
                    format!("{} ✓", crate::t!("preview.copied"))
                } else {
                    crate::t!("url.copy_clean").to_string()
                };
                Some(render_top_utility_chip(
                    "top-url-clean-chip",
                    label,
                    show_copied,
                    palette,
                    move |cx| cb(SharedString::from("top-url-clean-chip"), clean.clone(), cx),
                ))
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
                let label = if show_copied {
                    format!("{} ✓", crate::t!("preview.copied"))
                } else {
                    crate::t!("preview.copy_paths").to_string()
                };
                Some(render_top_utility_chip(
                    "top-files-copy-paths",
                    label,
                    show_copied,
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
                        .rounded(px(999.0))
                        .flex_shrink_0()
                        .bg(dot_color),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .line_height(px(16.0))
                        .font_weight(if has_alias {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(palette.text_primary)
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
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(palette.text_muted)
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
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.accent_blue_soft)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(9.0))
                            .line_height(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.accent_blue)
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
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
                        .child(format!("{time_str} · {size_metric}")),
                )
                .when_some(utility_chip, |el, chip| el.child(chip)),
        )
        .into_any_element()
}

/// Renders the bottom action bar with secondary item operations and the primary paste action.
pub(super) fn render_clean_action_bar(
    item: &ClipItem,
    ui_scale: f32,
    selected_snippet: Option<String>,
    copied_badge: Option<&str>,
    palette: &ThemePalette,
    callbacks: &PreviewCallbacks,
) -> AnyElement {
    let act_font = spx(ui_scale, 11.0);
    let act_lh = spx(ui_scale, 15.0);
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

    let left_link_btn = |btn_id: &'static str, label: String, fg, hover_fg, cb: WindowAction| {
        div()
            .id(btn_id)
            .cursor_pointer()
            .px(px(7.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .hover(move |s| s.bg(palette.bg_elevated).text_color(hover_fg))
            .text_size(px(11.0))
            .line_height(px(14.0))
            .text_color(fg)
            .on_click(move |_, win, cx| cb(win, cx))
            .child(label)
    };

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
                .gap(px(2.0))
                .child(left_link_btn(
                    "preview-act-favorite",
                    if is_pinned {
                        crate::t!("footer.favorited_state").to_string()
                    } else {
                        crate::t!("footer.favorite").to_string()
                    },
                    if is_pinned {
                        palette.accent_amber
                    } else {
                        palette.text_muted
                    },
                    palette.text_primary,
                    Rc::new(move |_, _| on_pin(id)),
                ))
                .child(left_link_btn(
                    "preview-act-alias",
                    crate::t!("preview.alias").to_string(),
                    if has_alias {
                        palette.text_primary
                    } else {
                        palette.text_muted
                    },
                    palette.text_primary,
                    on_alias,
                ))
                .child(left_link_btn(
                    "preview-act-group",
                    "分组".to_owned(),
                    if has_group {
                        palette.accent_blue
                    } else {
                        palette.text_muted
                    },
                    palette.text_primary,
                    on_group,
                ))
                .when(is_editable_text, |el| {
                    el.child(left_link_btn(
                        "preview-act-edit",
                        crate::t!("preview.edit").to_string(),
                        palette.text_muted,
                        palette.text_primary,
                        on_edit,
                    ))
                })
                .child(left_link_btn(
                    "preview-act-del",
                    crate::t!("preview.delete").to_string(),
                    palette.text_muted,
                    palette.accent_red,
                    Rc::new(move |_, cx| on_del(id, cx)),
                )),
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
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(palette.text_secondary)
                            .on_click(move |_, _, _| on_open_url(u.clone()))
                            .child(crate::t!("url.open_browser").to_string()),
                    )
                })
                .when(!is_url && show_plain_btn, |el| {
                    el.child(
                        div()
                            .id("preview-act-paste-plain")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .text_color(palette.text_secondary)
                            .on_click(move |_, _, _| on_paste_plain(id, true))
                            .child(crate::t!("footer.paste_plain").to_string()),
                    )
                })
                .when_some(selected_snippet, |el, snippet| {
                    let cb = Rc::clone(&on_copy_selected);
                    el.child(
                        div()
                            .id("preview-act-copy-selected")
                            .cursor_pointer()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(if selected_copied {
                                palette.accent_green_soft
                            } else {
                                palette.accent_blue_soft
                            })
                            .hover(|s| {
                                if selected_copied {
                                    s
                                } else {
                                    s.bg(palette.bg_selected)
                                }
                            })
                            .text_size(px(act_font))
                            .line_height(px(act_lh))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if selected_copied {
                                palette.accent_green
                            } else {
                                palette.accent_blue
                            })
                            .on_click(move |_, _, cx| {
                                cb(
                                    SharedString::from("preview-copy-selected"),
                                    snippet.clone(),
                                    cx,
                                )
                            })
                            .child(if selected_copied {
                                format!("{} ✓", crate::t!("preview.copied"))
                            } else {
                                crate::t!("preview.copy_selected").to_string()
                            }),
                    )
                })
                .child(
                    div()
                        .id("preview-act-pin-screen")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .bg(palette.accent_blue_soft)
                        .hover(|s| s.bg(palette.bg_hover))
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_blue)
                        .on_click(move |_, _, _| on_pin_screen(id))
                        .child(crate::t!("preview.pin_to_screen").to_string()),
                )
                .child(
                    div()
                        .id("preview-act-paste")
                        .cursor_pointer()
                        .flex_shrink_0()
                        .px(px(spx(ui_scale, 13.0)))
                        .py(px(spx(ui_scale, 5.0)))
                        .rounded(px(7.0))
                        .bg(palette.accent_blue)
                        .text_size(px(act_font))
                        .line_height(px(act_lh))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_on_primary)
                        .on_click(move |_, _, _| on_paste(id, false))
                        .child(crate::t!("footer.paste_now").to_string()),
                ),
        )
        .into_any_element()
}
