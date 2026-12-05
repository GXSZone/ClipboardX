//! Liquid Glass v2 smart preview card renderers for [`HoverPreviewPopupView`].

use std::rc::Rc;
use std::sync::Arc;

use clipboardx_core::service::format_bytes;
use clipboardx_model::{ClipItem, ClipKind, LayoutSpec, SmartSubtype, VaultEntry};
use clipboardx_platform::{open_external_url, reveal_file_in_os};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, Hsla, Image, ImageSource, MouseButton, ObjectFit,
    SharedString, StyledText, div, img, px,
};
use rust_i18n::t;

use crate::history::preview::{
    MAX_PREVIEW_TEXT_BYTES, PreparedPreview, compute_color_formats, format_relative_time,
    format_unix_timestamp_with_offset, parse_url_parts, tokens_to_highlights,
};
use crate::icons::{render_selectable_text_box, selected_textarea_snippet};
use crate::theme::{
    GlassTokens, ThemePalette, contrasting_fg_for_hex, mono_font_family, parse_hex_str_hsla,
    ui_font_family, ui_weight_bold, vertical_gradient,
};

use super::HoverPreviewPopupView;
use super::geometry::{
    HOVER_CARD_RADIUS, HoverPreviewContent, hover_content_supports_custom_height,
};

/// Bundled rendering inputs for hover clip cards and bodies.
struct HoverPreviewRenderParams<'a> {
    item: &'a ClipItem,
    prep: &'a PreparedPreview,
    image: Option<Arc<Image>>,
    image_orig_dims: (u32, u32),
    copied_key: Option<&'a str>,
    palette: &'a ThemePalette,
    glass: &'a GlassTokens,
}

fn shift_swatch_lightness(color: Hsla, delta: f32) -> Hsla {
    Hsla {
        l: (color.l + delta).clamp(0.0, 1.0),
        ..color
    }
}

impl HoverPreviewPopupView {
    pub(super) fn render_card_interior(
        &mut self,
        copied_key: Option<&str>,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        match &self.spec.content.clone() {
            HoverPreviewContent::Clip {
                item,
                prepared,
                image,
                image_orig_dims,
            } => {
                // Full-bleed borderless image card when there is no OCR text.
                if item.summary.kind == ClipKind::Image && item.summary.ocr_text.trim().is_empty() {
                    let inner_r = (HOVER_CARD_RADIUS - 1.25).max(0.0);
                    if let Some(decoded) = image {
                        return img(ImageSource::Image(Arc::clone(decoded)))
                            .size_full()
                            .rounded(px(inner_r))
                            .object_fit(ObjectFit::Cover)
                            .into_any_element();
                    }
                    let (w, h) = *image_orig_dims;
                    return div()
                        .size_full()
                        .rounded(px(inner_r))
                        .bg(glass.card_bg_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(mono_font_family())
                        .text_size(px(11.0))
                        .text_color(glass.text_muted)
                        .child(format!("PNG {w} × {h}"))
                        .into_any_element();
                }

                self.render_structured_clip_card(
                    HoverPreviewRenderParams {
                        item,
                        prep: prepared,
                        image: image.clone(),
                        image_orig_dims: *image_orig_dims,
                        copied_key,
                        palette,
                        glass,
                    },
                    cx,
                )
            }
            HoverPreviewContent::Vault(entry) => {
                self.render_vault_hover_card(entry, copied_key, palette, glass, cx)
            }
        }
    }

    fn render_structured_clip_card(
        &mut self,
        params: HoverPreviewRenderParams<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let HoverPreviewRenderParams {
            item,
            prep,
            image,
            image_orig_dims,
            copied_key,
            palette,
            glass,
        } = params;
        let summary = &item.summary;
        let source = summary.source_app_name.as_deref().unwrap_or("System");
        let alias_trimmed = summary.alias.trim();
        let has_alias = !alias_trimmed.is_empty();
        let time_str = format_relative_time(summary.updated_at_ms);

        let (kind_label, dot_color) = match summary.kind {
            ClipKind::Image => (t!("filter.image").to_string(), palette.accent_purple),
            ClipKind::Files => (t!("filter.files").to_string(), glass.text_secondary),
            ClipKind::Text | ClipKind::RichText => match summary.subtype {
                SmartSubtype::Color => (t!("filter.color").to_string(), palette.accent_blue),
                SmartSubtype::Url => ("URL".to_owned(), palette.accent_blue),
                SmartSubtype::Jwt => ("JWT".to_owned(), palette.accent_amber),
                SmartSubtype::Json => ("JSON".to_owned(), palette.accent_green),
                SmartSubtype::Code => (
                    summary
                        .detected_lang
                        .as_deref()
                        .unwrap_or("CODE")
                        .to_uppercase(),
                    palette.accent_purple,
                ),
                SmartSubtype::Timestamp => ("TIMESTAMP".to_owned(), palette.accent_amber),
                SmartSubtype::Base64 => ("BASE64".to_owned(), palette.accent_purple),
                SmartSubtype::Plain => {
                    if summary.kind == ClipKind::RichText {
                        ("RTF".to_owned(), palette.accent_blue)
                    } else {
                        (t!("filter.text").to_string(), palette.accent_blue)
                    }
                }
            },
        };

        let metric = match summary.kind {
            ClipKind::Image => {
                let (w, h) = image_orig_dims;
                if w > 0 && h > 0 {
                    format!("{w}×{h}")
                } else {
                    format_bytes(summary.byte_size)
                }
            }
            ClipKind::Files => {
                t!("search.count_items", count = prep.file_entries.len()).to_string()
            }
            ClipKind::Text | ClipKind::RichText => match summary.subtype {
                SmartSubtype::Color => String::new(),
                SmartSubtype::Json | SmartSubtype::Code => {
                    format!("{}L · {}ch", prep.code_total_lines, prep.char_count)
                }
                _ => format!("{}L · {}ch", prep.line_count, prep.char_count),
            },
        };

        let header_action = self.render_header_chip(item, prep, copied_key, palette, glass, cx);
        let body = self.render_clip_body(
            HoverPreviewRenderParams {
                item,
                prep,
                image,
                image_orig_dims,
                copied_key,
                palette,
                glass,
            },
            cx,
        );
        let resizable = hover_content_supports_custom_height(&self.spec.content);
        let is_resizing = self.resizing_height.is_some();
        let is_zh = rust_i18n::locale().to_lowercase().starts_with("zh");
        let hover_semantic_badge: Option<(String, String, Hsla, Hsla)> =
            if let Some(cron) = prep.semantic.cron.as_ref() {
                Some((
                    t!("preview.semantic_cron").to_string(),
                    if is_zh {
                        cron.zh_cn.clone()
                    } else {
                        cron.en_us.clone()
                    },
                    glass.accent_soft_bg,
                    glass.accent_text,
                ))
            } else if let Some(sens) = prep.semantic.sensitive.as_ref() {
                Some((
                    t!("preview.semantic_sensitive_badge").to_string(),
                    sens.label.clone(),
                    palette.accent_amber_soft,
                    palette.accent_amber,
                ))
            } else {
                prep.semantic.otp_code.as_ref().map(|otp| {
                    (
                        t!("preview.semantic_otp_badge").to_string(),
                        otp.clone(),
                        palette.accent_amber_soft,
                        palette.accent_amber,
                    )
                })
            };

        div()
            .size_full()
            .font_family(ui_font_family())
            .text_color(glass.text_strong)
            .pt(px(11.0))
            .px(px(12.0))
            .pb(px(if resizable { 3.0 } else { 11.0 }))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .size(px(6.5))
                                    .rounded(px(999.0))
                                    .flex_shrink_0()
                                    .bg(dot_color),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .line_height(px(14.5))
                                    .font_weight(if has_alias {
                                        ui_weight_bold()
                                    } else {
                                        FontWeight::SEMIBOLD
                                    })
                                    .text_color(glass.text_strong)
                                    .truncate()
                                    .child(if has_alias {
                                        alias_trimmed.to_owned()
                                    } else {
                                        kind_label
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(if metric.is_empty() {
                                        format!("· {source} · {time_str}")
                                    } else {
                                        format!("· {source} · {metric}")
                                    }),
                            ),
                    )
                    .when_some(header_action, |el, chip| el.child(chip)),
            )
            .when_some(
                hover_semantic_badge,
                |el, (tag, detail, pill_bg, pill_fg)| {
                    el.child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .rounded(px(11.0))
                            .bg(glass.card_bg_tinted)
                            .border(px(0.75))
                            .border_color(glass.hairline_border)
                            .px(px(8.0))
                            .py(px(4.5))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(999.0))
                                    .bg(pill_bg)
                                    .text_size(px(8.5))
                                    .line_height(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pill_fg)
                                    .child(tag),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_body)
                                    .truncate()
                                    .child(detail),
                            ),
                    )
                },
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(body),
            )
            .when(resizable, |el| {
                el.child(
                    div()
                        .id("hover-preview-resize-handle")
                        .occlude()
                        .w_full()
                        .h(px(10.0))
                        .flex_shrink_0()
                        .cursor_ns_resize()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::start_height_resize))
                        .child(div().w(px(34.0)).h(px(3.0)).rounded(px(999.0)).bg(
                            if is_resizing {
                                glass.accent_primary
                            } else {
                                glass.hairline_border_strong
                            },
                        )),
                )
            })
            .into_any_element()
    }

    fn render_header_chip(
        &self,
        item: &ClipItem,
        prep: &PreparedPreview,
        copied_key: Option<&str>,
        _palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        match item.summary.kind {
            ClipKind::Image | ClipKind::Files => {
                let ocr = item.summary.ocr_text.trim().to_owned();
                if ocr.is_empty() {
                    return None;
                }
                let selected = selected_textarea_snippet(&self.selectable_text, cx);
                let (label, payload) = if let Some(sel) = selected {
                    (t!("preview.copy_selected").to_string(), sel)
                } else {
                    (t!("preview.ocr_copy").to_string(), ocr)
                };
                Some(self.copy_micro_chip("hov-copy-ocr", &label, payload, copied_key, glass, cx))
            }
            ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
                SmartSubtype::Json | SmartSubtype::Code => {
                    let selected = selected_textarea_snippet(&self.selectable_text, cx);
                    let full_payload = if item.full_text.len() > MAX_PREVIEW_TEXT_BYTES {
                        item.full_text.clone()
                    } else {
                        prep.code_formatted.clone()
                    };
                    let (label, payload) = if let Some(sel) = selected {
                        (t!("preview.copy_selected").to_string(), sel)
                    } else if item.summary.subtype == SmartSubtype::Json {
                        (t!("preview.copy_formatted").to_string(), full_payload)
                    } else {
                        (t!("preview.copy").to_string(), full_payload)
                    };
                    Some(self.copy_micro_chip(
                        "hov-copy-code",
                        &label,
                        payload,
                        copied_key,
                        glass,
                        cx,
                    ))
                }
                SmartSubtype::Url => {
                    let raw_url = item.full_text.trim().to_owned();
                    let clean_chip = self.copy_micro_chip(
                        "hov-copy-clean-url",
                        &t!("url.copy_clean"),
                        prep.url_clean.clone(),
                        copied_key,
                        glass,
                        cx,
                    );
                    let hover_bg = glass.accent_soft_border;
                    Some(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(clean_chip)
                            .child(
                                div()
                                    .id("hov-open-url")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(2.5))
                                    .rounded(px(999.0))
                                    .bg(glass.accent_soft_bg)
                                    .border(px(0.75))
                                    .border_color(glass.accent_soft_border)
                                    .hover(move |s| s.bg(hover_bg))
                                    .text_size(px(9.5))
                                    .line_height(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(glass.accent_text)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = open_external_url(&raw_url);
                                    })
                                    .child(t!("url.open_browser").to_string()),
                            )
                            .into_any_element(),
                    )
                }
                SmartSubtype::Jwt => {
                    let payload = prep
                        .jwt_parts
                        .as_ref()
                        .map(|p| p.payload.clone())
                        .unwrap_or_default();
                    Some(self.copy_micro_chip(
                        "hov-copy-jwt",
                        &t!("preview.copy_json"),
                        payload,
                        copied_key,
                        glass,
                        cx,
                    ))
                }
                SmartSubtype::Base64 => {
                    let decoded = prep.base64_decoded_full.clone()?;
                    Some(self.copy_micro_chip(
                        "hov-copy-b64",
                        &t!("preview.copy_decoded"),
                        decoded,
                        copied_key,
                        glass,
                        cx,
                    ))
                }
                SmartSubtype::Plain => {
                    let selected = selected_textarea_snippet(&self.selectable_text, cx);
                    let (label, payload) = if let Some(sel) = selected {
                        (t!("preview.copy_selected").to_string(), sel)
                    } else if item.summary.kind == ClipKind::RichText {
                        (t!("footer.paste_plain").to_string(), item.full_text.clone())
                    } else {
                        (t!("preview.copy").to_string(), item.full_text.clone())
                    };
                    Some(self.copy_micro_chip(
                        "hov-copy-plain",
                        &label,
                        payload,
                        copied_key,
                        glass,
                        cx,
                    ))
                }
                SmartSubtype::Color | SmartSubtype::Timestamp => None,
            },
        }
    }

    fn copy_micro_chip(
        &self,
        id: &'static str,
        label: &str,
        payload: String,
        copied_key: Option<&str>,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let is_copied = copied_key == Some(id);
        let hover_bg = glass.close_btn_hover_bg;
        div()
            .id(id)
            .cursor_pointer()
            .flex_shrink_0()
            .px(px(8.0))
            .py(px(2.5))
            .rounded(px(999.0))
            .bg(if is_copied {
                glass.status_green_bg
            } else {
                glass.close_btn_bg
            })
            .border(px(0.75))
            .border_color(if is_copied {
                glass.status_green_border
            } else {
                glass.hairline_border
            })
            .hover(move |s| if is_copied { s } else { s.bg(hover_bg) })
            .text_size(px(9.5))
            .line_height(px(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if is_copied {
                glass.status_green_text
            } else {
                glass.text_body
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.copy_text_with_feedback(id, payload.clone(), cx);
            }))
            .child(if is_copied {
                format!("{} ✓", t!("preview.copied"))
            } else {
                label.to_owned()
            })
            .into_any_element()
    }

    fn render_clip_body(
        &self,
        params: HoverPreviewRenderParams<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let HoverPreviewRenderParams {
            item,
            prep,
            image,
            image_orig_dims,
            copied_key,
            palette,
            glass,
        } = params;
        match item.summary.kind {
            ClipKind::Image => {
                let (w, h) = image_orig_dims;
                let weak_copy = cx.weak_entity();
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(7.0))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(88.0))
                            .w_full()
                            .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                            .bg(glass.card_bg_tinted)
                            .border(px(0.75))
                            .border_color(glass.hairline_border)
                            .p(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .child(if let Some(decoded) = image {
                                img(ImageSource::Image(decoded))
                                    .max_w_full()
                                    .max_h_full()
                                    .rounded(px(9.0))
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element()
                            } else {
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .text_color(glass.text_muted)
                                    .child(format!("PNG {w} × {h}"))
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .id("hover-img-ocr-scroll")
                            .w_full()
                            .flex_1()
                            .min_h(px(74.0))
                            .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                            .bg(glass.card_bg)
                            .border(px(0.75))
                            .border_color(glass.hairline_border)
                            .px(px(10.0))
                            .py(px(7.0))
                            .overflow_hidden()
                            .child(render_selectable_text_box(
                                "hover-img-ocr-selectable",
                                &self.selectable_text,
                                10.5,
                                15.5,
                                ui_font_family(),
                                glass.text_strong,
                                Rc::new(move |sel, cx| {
                                    let _ = weak_copy.update(cx, |this, cx| {
                                        this.copy_text_with_feedback("hov-copy-ocr", sel, cx);
                                    });
                                }),
                            )),
                    )
                    .into_any_element()
            }
            ClipKind::Files => {
                let has_ocr = !item.summary.ocr_text.trim().is_empty();
                let row_hover_bg = glass.row_hover_bg;
                let accent_soft_bg = glass.accent_soft_bg;
                let accent_text = glass.accent_text;
                let mut list = div()
                    .id("hover-files-scroll")
                    .w_full()
                    .when(has_ocr, |el| el.flex_shrink_0().max_h(px(116.0)))
                    .when(!has_ocr, |el| el.size_full())
                    .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                    .bg(glass.card_bg)
                    .border(px(0.75))
                    .border_color(glass.hairline_border)
                    .p(px(5.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(3.0));
                for (idx, (path, exists)) in prep.file_entries.iter().enumerate() {
                    let exists = *exists;
                    let row_id = SharedString::from(format!("hov-file-{idx}"));
                    let row_id_click = row_id.clone();
                    let is_copied = copied_key == Some(row_id.as_ref());
                    let path_copy = path.clone();
                    let path_reveal = path.clone();
                    list = list.child(
                        div()
                            .id(row_id)
                            .cursor_pointer()
                            .w_full()
                            .flex_shrink_0()
                            .rounded(px(8.5))
                            .bg(if is_copied {
                                glass.status_green_bg
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .hover(move |s| if is_copied { s } else { s.bg(row_hover_bg) })
                            .px(px(7.0))
                            .py(px(4.5))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_text_with_feedback(
                                    row_id_click.clone(),
                                    path_copy.clone(),
                                    cx,
                                );
                            }))
                            .child(div().size(px(5.5)).rounded(px(999.0)).flex_shrink_0().bg(
                                if exists {
                                    glass.status_green_dot
                                } else {
                                    glass.text_muted
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .text_color(if exists {
                                        glass.text_strong
                                    } else {
                                        glass.text_muted
                                    })
                                    .truncate()
                                    .child(path.clone()),
                            )
                            .when(is_copied, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(glass.status_green_text)
                                        .child("✓"),
                                )
                            })
                            .when(exists && !is_copied, |el| {
                                el.child(
                                    div()
                                        .id(SharedString::from(format!("hov-reveal-{idx}")))
                                        .cursor_pointer()
                                        .flex_shrink_0()
                                        .px(px(6.5))
                                        .py(px(1.5))
                                        .rounded(px(999.0))
                                        .bg(glass.close_btn_bg)
                                        .hover(move |s| {
                                            s.bg(accent_soft_bg).text_color(accent_text)
                                        })
                                        .text_size(px(9.0))
                                        .line_height(px(12.0))
                                        .text_color(glass.text_secondary)
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            let _ = reveal_file_in_os(&path_reveal);
                                        })
                                        .child(t!("preview.reveal_file").to_string()),
                                )
                            }),
                    );
                }
                if has_ocr {
                    let weak_copy = cx.weak_entity();
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .child(list)
                        .child(
                            div()
                                .id("hover-file-ocr-scroll")
                                .flex_1()
                                .min_h(px(72.0))
                                .w_full()
                                .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                                .bg(glass.card_bg)
                                .border(px(0.75))
                                .border_color(glass.hairline_border)
                                .px(px(10.0))
                                .py(px(7.0))
                                .overflow_hidden()
                                .child(render_selectable_text_box(
                                    "hover-file-ocr-selectable",
                                    &self.selectable_text,
                                    10.5,
                                    15.5,
                                    ui_font_family(),
                                    glass.text_strong,
                                    Rc::new(move |sel, cx| {
                                        let _ = weak_copy.update(cx, |this, cx| {
                                            this.copy_text_with_feedback("hov-copy-ocr", sel, cx);
                                        });
                                    }),
                                )),
                        )
                        .into_any_element()
                } else {
                    list.into_any_element()
                }
            }
            ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
                SmartSubtype::Color => {
                    let hex_str = &prep.color_hex;
                    let swatch_bg = parse_hex_str_hsla(hex_str).unwrap_or(palette.accent_blue);
                    let swatch_grad = vertical_gradient(
                        shift_swatch_lightness(swatch_bg, 0.06),
                        shift_swatch_lightness(swatch_bg, -0.05),
                    );
                    let swatch_fg = contrasting_fg_for_hex(hex_str);
                    let info = prep
                        .color_formats
                        .clone()
                        .unwrap_or_else(|| compute_color_formats(hex_str));
                    let best_ratio = info.vs_white.max(info.vs_black);
                    let wcag = format!("WCAG {:.1}:1", best_ratio);

                    let rows = [
                        ("HEX", info.hex.clone()),
                        ("RGB", info.rgb),
                        ("HSL", info.hsl),
                        ("OKLCH", info.oklch),
                    ];
                    let row_hover_bg = glass.row_hover_bg;
                    let mut table = div()
                        .w_full()
                        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                        .bg(glass.card_bg)
                        .border(px(0.75))
                        .border_color(glass.hairline_border)
                        .overflow_hidden()
                        .p(px(3.0))
                        .flex()
                        .flex_col();
                    for (idx, (k, v)) in rows.into_iter().enumerate() {
                        if idx > 0 {
                            table = table.child(div().w_full().h(px(1.0)).bg(glass.divider));
                        }
                        let key_id = SharedString::from(format!("hov-clr-{idx}"));
                        let key_click = key_id.clone();
                        let is_copied = copied_key == Some(key_id.as_ref());
                        let v_copy = v.clone();
                        table = table.child(
                            div()
                                .id(key_id)
                                .cursor_pointer()
                                .w_full()
                                .h(px(27.0))
                                .rounded(px(8.0))
                                .bg(if is_copied {
                                    glass.status_green_bg
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .hover(move |s| if is_copied { s } else { s.bg(row_hover_bg) })
                                .px(px(7.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.copy_text_with_feedback(
                                        key_click.clone(),
                                        v_copy.clone(),
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .w(px(38.0))
                                        .flex_shrink_0()
                                        .font_family(mono_font_family())
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(glass.text_muted)
                                        .child(k),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(mono_font_family())
                                        .text_size(px(10.5))
                                        .text_color(glass.text_strong)
                                        .truncate()
                                        .child(v),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(999.0))
                                        .bg(if is_copied {
                                            glass.status_green_bg
                                        } else {
                                            glass.close_btn_bg
                                        })
                                        .text_size(px(9.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_copied {
                                            glass.status_green_text
                                        } else {
                                            glass.text_secondary
                                        })
                                        .child(if is_copied {
                                            format!("{} ✓", t!("preview.copied"))
                                        } else {
                                            t!("preview.copy").to_string()
                                        }),
                                ),
                        );
                    }

                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w_full()
                                .h(px(52.0))
                                .flex_shrink_0()
                                .rounded(px(LayoutSpec::CARD_RADIUS))
                                .bg(swatch_grad)
                                .border(px(0.75))
                                .border_color(glass.hairline_border)
                                .px(px(12.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .text_size(px(16.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(swatch_fg)
                                        .child(info.hex),
                                )
                                .child(
                                    div()
                                        .px(px(7.5))
                                        .py(px(2.5))
                                        .rounded(px(999.0))
                                        .bg(gpui_kit::hsla(
                                            swatch_fg.h,
                                            swatch_fg.s,
                                            swatch_fg.l,
                                            0.2,
                                        ))
                                        .font_family(mono_font_family())
                                        .text_size(px(9.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(swatch_fg)
                                        .child(wcag),
                                ),
                        )
                        .child(table)
                        .into_any_element()
                }
                SmartSubtype::Url => {
                    let raw_url = item.full_text.trim();
                    let parsed = prep
                        .url_parts
                        .clone()
                        .unwrap_or_else(|| parse_url_parts(raw_url));
                    let row_hover_bg = glass.row_hover_bg;
                    let mut param_table = div()
                        .w_full()
                        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                        .bg(glass.card_bg)
                        .border(px(0.75))
                        .border_color(glass.hairline_border)
                        .overflow_hidden()
                        .p(px(3.0))
                        .flex()
                        .flex_col();
                    for (idx, (k, v)) in parsed.params.iter().enumerate() {
                        if idx > 0 {
                            param_table =
                                param_table.child(div().w_full().h(px(1.0)).bg(glass.divider));
                        }
                        let key_id = SharedString::from(format!("hov-url-p-{idx}"));
                        let key_click = key_id.clone();
                        let is_copied = copied_key == Some(key_id.as_ref());
                        let v_copy = v.clone();
                        let is_tracking = k.starts_with("utm_")
                            || matches!(
                                k.to_ascii_lowercase().as_str(),
                                "fbclid" | "gclid" | "spm" | "ref" | "igshid"
                            );
                        param_table = param_table.child(
                            div()
                                .id(key_id)
                                .cursor_pointer()
                                .w_full()
                                .rounded(px(8.0))
                                .flex_shrink_0()
                                .bg(if is_copied {
                                    glass.status_green_bg
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .hover(move |s| if is_copied { s } else { s.bg(row_hover_bg) })
                                .px(px(7.0))
                                .py(px(5.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.copy_text_with_feedback(
                                        key_click.clone(),
                                        v_copy.clone(),
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if is_tracking {
                                            palette.accent_amber
                                        } else {
                                            glass.accent_text
                                        })
                                        .child(k.clone()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(mono_font_family())
                                        .text_size(px(10.0))
                                        .text_color(if is_copied {
                                            glass.status_green_text
                                        } else {
                                            glass.text_strong
                                        })
                                        .truncate()
                                        .text_right()
                                        .child(if is_copied {
                                            format!("{} ✓", t!("preview.copied"))
                                        } else {
                                            v.clone()
                                        }),
                                ),
                        );
                    }

                    div()
                        .id("hover-url-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .child(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                                .bg(glass.accent_soft_bg)
                                .border(px(0.75))
                                .border_color(glass.accent_soft_border)
                                .px(px(10.0))
                                .py(px(8.0))
                                .flex()
                                .flex_col()
                                .gap(px(4.5))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .px(px(6.5))
                                                .py(px(1.5))
                                                .rounded(px(999.0))
                                                .bg(glass.card_bg)
                                                .font_family(mono_font_family())
                                                .text_size(px(8.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(glass.accent_text)
                                                .child(parsed.scheme.to_uppercase()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .font_family(mono_font_family())
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(glass.text_strong)
                                                .truncate()
                                                .child(parsed.host),
                                        ),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .text_size(px(10.5))
                                        .line_height(px(15.0))
                                        .text_color(glass.accent_text)
                                        .child(prep.url_truncated.clone()),
                                ),
                        )
                        .when(!parsed.params.is_empty(), |el| el.child(param_table))
                        .into_any_element()
                }
                SmartSubtype::Jwt => {
                    let Some(decoded) = prep.jwt_parts.as_ref() else {
                        return div().into_any_element();
                    };
                    let payload_vis = prep.jwt_payload_vis.clone();
                    let payload_hl = tokens_to_highlights(&prep.jwt_payload_tokens, palette);
                    let (status_label, status_bg, status_fg) = match decoded.is_expired {
                        Some(false) => (
                            t!("preview.jwt_valid").to_string(),
                            glass.status_green_bg,
                            glass.status_green_text,
                        ),
                        Some(true) => (
                            t!("preview.jwt_expired").to_string(),
                            gpui_kit::Hsla {
                                a: 0.14,
                                ..palette.accent_red
                            },
                            glass.danger_text,
                        ),
                        None => ("Claims".to_owned(), glass.close_btn_bg, glass.text_muted),
                    };

                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w_full()
                                .flex_shrink_0()
                                .rounded(px(12.0))
                                .bg(palette.accent_purple_soft)
                                .border(px(0.75))
                                .border_color(glass.hairline_border)
                                .px(px(9.0))
                                .py(px(5.5))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(mono_font_family())
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.accent_purple)
                                        .truncate()
                                        .child(format!(
                                            "{} · {}",
                                            decoded.alg, prep.jwt_header_compact
                                        )),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(6.5))
                                        .py(px(1.5))
                                        .rounded(px(999.0))
                                        .bg(status_bg)
                                        .text_size(px(9.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(status_fg)
                                        .child(status_label),
                                ),
                        )
                        .child(
                            div()
                                .id("hover-jwt-scroll")
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .rounded(px(12.0))
                                .bg(glass.card_bg)
                                .border(px(0.75))
                                .border_color(glass.hairline_border)
                                .px(px(10.0))
                                .py(px(8.0))
                                .overflow_y_scroll()
                                .font_family(mono_font_family())
                                .text_size(px(10.5))
                                .line_height(px(15.0))
                                .text_color(glass.text_strong)
                                .child(StyledText::new(payload_vis).with_highlights(payload_hl)),
                        )
                        .into_any_element()
                }
                SmartSubtype::Timestamp => {
                    let info = prep.timestamp_formats.clone().unwrap_or_else(|| {
                        format_unix_timestamp_with_offset(
                            item.full_text.trim(),
                            clipboardx_platform::local_utc_offset_seconds(),
                        )
                    });
                    let rows = [
                        (t!("preview.local_time").to_string(), info.iso_local),
                        ("UTC".to_owned(), info.iso_utc),
                        ("Sec".to_owned(), info.seconds),
                        ("Ms".to_owned(), info.millis),
                    ];
                    let row_hover_bg = glass.row_hover_bg;
                    let mut table = div()
                        .size_full()
                        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                        .bg(glass.card_bg)
                        .border(px(0.75))
                        .border_color(glass.hairline_border)
                        .overflow_hidden()
                        .p(px(3.0))
                        .flex()
                        .flex_col();
                    for (idx, (k, v)) in rows.into_iter().enumerate() {
                        if idx > 0 {
                            table = table.child(div().w_full().h(px(1.0)).bg(glass.divider));
                        }
                        let key_id = SharedString::from(format!("hov-ts-{idx}"));
                        let key_click = key_id.clone();
                        let is_copied = copied_key == Some(key_id.as_ref());
                        let v_copy = v.clone();
                        table = table.child(
                            div()
                                .id(key_id)
                                .cursor_pointer()
                                .w_full()
                                .flex_1()
                                .rounded(px(8.0))
                                .bg(if is_copied {
                                    glass.status_green_bg
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .hover(move |s| if is_copied { s } else { s.bg(row_hover_bg) })
                                .px(px(7.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.copy_text_with_feedback(
                                        key_click.clone(),
                                        v_copy.clone(),
                                        cx,
                                    );
                                }))
                                .child(
                                    div()
                                        .text_size(px(9.5))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(glass.text_muted)
                                        .child(k),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font_family())
                                        .text_size(px(10.5))
                                        .text_color(if is_copied {
                                            glass.status_green_text
                                        } else {
                                            glass.text_strong
                                        })
                                        .child(if is_copied {
                                            format!("{} ✓", t!("preview.copied"))
                                        } else {
                                            v
                                        }),
                                ),
                        );
                    }
                    table.into_any_element()
                }
                SmartSubtype::Base64 => {
                    if let Some(decoded_img) = image {
                        return div()
                            .size_full()
                            .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                            .bg(glass.card_bg_tinted)
                            .border(px(0.75))
                            .border_color(glass.hairline_border)
                            .p(px(8.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(ImageSource::Image(decoded_img))
                                    .max_w_full()
                                    .max_h(px(148.0))
                                    .rounded(px(9.0))
                                    .object_fit(ObjectFit::Contain),
                            )
                            .into_any_element();
                    }
                    div()
                        .id("hover-b64-scroll")
                        .size_full()
                        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                        .bg(glass.card_bg)
                        .border(px(0.75))
                        .border_color(glass.hairline_border)
                        .px(px(10.0))
                        .py(px(8.0))
                        .overflow_y_scroll()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(15.0))
                        .text_color(glass.text_strong)
                        .child(prep.base64_decoded_truncated.clone())
                        .into_any_element()
                }
                SmartSubtype::Json | SmartSubtype::Code => {
                    let weak_copy = cx.weak_entity();
                    div()
                        .id("hover-code-scroll")
                        .size_full()
                        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                        .bg(glass.card_bg)
                        .border(px(0.75))
                        .border_color(glass.hairline_border)
                        .px(px(10.0))
                        .py(px(8.0))
                        .overflow_hidden()
                        .child(render_selectable_text_box(
                            "hover-code-selectable",
                            &self.selectable_text,
                            10.5,
                            15.5,
                            mono_font_family(),
                            glass.text_strong,
                            Rc::new(move |sel, cx| {
                                let _ = weak_copy.update(cx, |this, cx| {
                                    this.copy_text_with_feedback("hov-copy-code", sel, cx);
                                });
                            }),
                        ))
                        .into_any_element()
                }
                SmartSubtype::Plain => {
                    let weak_copy = cx.weak_entity();
                    div()
                        .id("hover-plain-scroll")
                        .size_full()
                        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                        .bg(glass.card_bg)
                        .border(px(0.75))
                        .border_color(glass.hairline_border)
                        .px(px(10.0))
                        .py(px(8.0))
                        .overflow_hidden()
                        .child(render_selectable_text_box(
                            "hover-plain-selectable",
                            &self.selectable_text,
                            11.5,
                            18.0,
                            ui_font_family(),
                            glass.text_strong,
                            Rc::new(move |sel, cx| {
                                let _ = weak_copy.update(cx, |this, cx| {
                                    this.copy_text_with_feedback("hov-copy-plain", sel, cx);
                                });
                            }),
                        ))
                        .into_any_element()
                }
            },
        }
    }

    fn render_vault_hover_card(
        &self,
        entry: &VaultEntry,
        copied_key: Option<&str>,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let user_copy_chip = self.copy_micro_chip(
            "hov-vault-user",
            &t!("preview.copy"),
            entry.username.clone(),
            copied_key,
            glass,
            cx,
        );
        let note_trimmed = entry.note.trim();
        let seq_text = if entry.auto_submit {
            "User → Tab → Pass → Enter"
        } else {
            "User → Tab → Pass"
        };

        div()
            .size_full()
            .font_family(ui_font_family())
            .text_color(glass.text_strong)
            .pt(px(11.0))
            .px(px(12.0))
            .pb(px(11.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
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
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .size(px(7.0))
                                    .rounded(px(999.0))
                                    .flex_shrink_0()
                                    .bg(palette.accent_amber),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.text_strong)
                                    .truncate()
                                    .child(entry.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(1.5))
                            .rounded(px(999.0))
                            .bg(palette.accent_amber_soft)
                            .font_family(mono_font_family())
                            .text_size(px(8.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.accent_amber)
                            .child("VAULT"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                    .bg(glass.card_bg)
                    .border(px(0.75))
                    .border_color(glass.hairline_border)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(6.5))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(11.0))
                                    .text_color(glass.text_strong)
                                    .truncate()
                                    .child(entry.username.clone()),
                            )
                            .child(user_copy_chip),
                    )
                    .child(div().w_full().h(px(1.0)).bg(glass.divider))
                    .child(
                        div()
                            .w_full()
                            .px(px(10.0))
                            .py(px(6.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(11.0))
                                    .text_color(glass.text_muted)
                                    .child("••••••••••••"),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
                                    .text_color(glass.accent_text)
                                    .child(seq_text),
                            ),
                    ),
            )
            .when(!note_trimmed.is_empty(), |el| {
                el.child(
                    div()
                        .w_full()
                        .px(px(2.0))
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(glass.text_muted)
                        .truncate()
                        .child(note_trimmed.to_owned()),
                )
            })
            .into_any_element()
    }
}
