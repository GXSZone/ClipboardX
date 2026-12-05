//! Right-hand preview island showing cold detail payloads, smart color swatches,
//! image previews, OCR actions, and the bottom paste/favorite/delete action dock.

use std::sync::Arc;

use cbx_model::{ClipKind, ClipRowMeta, ColdClipDetail, RgbHex, SmartSubtype};
use cbx_ui_primitives::{
    AppIcon, ClickCallback, GlassTokens, UiScale, danger_action_button, hex_to_hsla,
    mono_font_family, primary_cta_button, render_icon, secondary_pill_button, ui_weight_bold,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Image, ImageSource, ObjectFit, StyledImage, div, img, px};

use crate::i18n::CopyBook;

/// Callbacks wired from the shell into the preview action dock.
pub struct PreviewActions {
    pub on_paste: ClickCallback,
    pub on_copy_plain: ClickCallback,
    pub on_toggle_favorite: ClickCallback,
    pub on_delete: ClickCallback,
    pub on_run_ocr: Option<ClickCallback>,
}

/// Input bundle for rendering the right-hand preview pane.
pub struct PreviewPaneParams<'a> {
    pub selected: Option<&'a ClipRowMeta>,
    pub detail: Option<&'a ColdClipDetail>,
    pub preview_image: Option<Arc<Image>>,
    pub copy: CopyBook,
    pub glass: &'a GlassTokens,
    pub scale: UiScale,
    pub prefer_semibold: bool,
    pub actions: Option<PreviewActions>,
}

/// Renders the right-hand preview island fully scaled by `scale`.
pub fn render_preview_pane(params: PreviewPaneParams<'_>) -> AnyElement {
    let PreviewPaneParams {
        selected,
        detail,
        preview_image,
        copy,
        glass,
        scale,
        prefer_semibold,
        actions,
    } = params;
    let Some(meta) = selected else {
        return div()
            .flex_1()
            .h_full()
            .rounded(scale.radius(14.0))
            .bg(glass.island_right_bg)
            .border(px(0.75))
            .border_color(glass.island_right_border)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(scale.px(8.0))
            .child(render_icon(
                AppIcon::Clipboard,
                scale.px(28.0),
                glass.text_subtle,
            ))
            .child(
                div()
                    .text_size(scale.font(12.0))
                    .text_color(glass.text_muted)
                    .child(copy.pick("选择一条记录查看详情", "Select an item to preview")),
            )
            .into_any_element();
    };

    let body_text = detail
        .map(|d| d.full_text.as_ref())
        .filter(|s| !s.is_empty())
        .unwrap_or(meta.title.as_ref());

    let color_swatch = (meta.subtype == SmartSubtype::Color)
        .then(|| RgbHex::parse_hex(body_text))
        .flatten();

    let is_code_like = matches!(meta.subtype, SmartSubtype::Code | SmartSubtype::Json);

    let mut content = div()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .p(scale.px(14.0))
        .flex()
        .flex_col()
        .gap(scale.px(10.0));

    if let Some(rgb) = color_swatch {
        let contrast_white = rgb.contrast_ratio(RgbHex(0xFF_FFFF));
        let contrast_black = rgb.contrast_ratio(RgbHex(0x00_0000));
        content = content.child(
            div()
                .w_full()
                .p(scale.px(12.0))
                .rounded(scale.radius(12.0))
                .bg(glass.card_bg)
                .border(px(0.75))
                .border_color(glass.hairline_border)
                .flex()
                .items_center()
                .gap(scale.px(12.0))
                .child(
                    div()
                        .w(scale.px(44.0))
                        .h(scale.px(44.0))
                        .rounded(scale.radius(10.0))
                        .bg(hex_to_hsla(rgb, 1.0))
                        .border(px(1.0))
                        .border_color(glass.hairline_border_strong),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(scale.px(3.0))
                        .child(
                            div()
                                .text_size(scale.font(14.0))
                                .font_family(mono_font_family())
                                .font_weight(ui_weight_bold(prefer_semibold))
                                .text_color(glass.text_strong)
                                .child(rgb.to_hex_string()),
                        )
                        .child(
                            div()
                                .text_size(scale.font(11.0))
                                .text_color(glass.text_muted)
                                .child(format!(
                                    "WCAG White {contrast_white:.1}:1 · Black {contrast_black:.1}:1"
                                )),
                        ),
                ),
        );
    }

    if meta.kind == ClipKind::Image {
        if let Some(image) = preview_image {
            content = content.child(
                div()
                    .w_full()
                    .max_h(scale.px(240.0))
                    .rounded(scale.radius(10.0))
                    .bg(glass.card_bg_tinted)
                    .border(px(0.75))
                    .border_color(glass.hairline_border)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Image(image))
                            .max_w_full()
                            .max_h(scale.px(240.0))
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        }
        if let Some(d) = detail
            && !d.ocr_text.is_empty()
        {
            content = content.child(
                div()
                    .w_full()
                    .p(scale.px(10.0))
                    .rounded(scale.radius(10.0))
                    .bg(glass.card_bg)
                    .border(px(0.75))
                    .border_color(glass.hairline_border)
                    .flex()
                    .flex_col()
                    .gap(scale.px(4.0))
                    .child(
                        div()
                            .text_size(scale.font(10.5))
                            .font_weight(ui_weight_bold(prefer_semibold))
                            .text_color(glass.accent_text)
                            .child("OCR"),
                    )
                    .child(
                        div()
                            .text_size(scale.font(12.0))
                            .line_height(scale.px(18.0))
                            .text_color(glass.text_body)
                            .child(d.ocr_text.to_string()),
                    ),
            );
        }
    } else {
        let mut text_box = div()
            .flex_1()
            .w_full()
            .p(scale.px(12.0))
            .rounded(scale.radius(10.0))
            .bg(if is_code_like {
                glass.card_bg_tinted
            } else {
                glass.card_bg
            })
            .border(px(0.75))
            .border_color(glass.hairline_border)
            .overflow_hidden()
            .text_size(scale.font(12.5))
            .line_height(scale.px(19.0))
            .text_color(glass.text_body);
        if is_code_like {
            text_box = text_box.font_family(mono_font_family());
        }
        // Cap rendered preview text to a bounded UTF-8 prefix (16 KiB) so multi-megabyte clips
        // never clone megabytes or stall GPUI text shaping on every frame.
        const MAX_PREVIEW_RENDER_BYTES: usize = 16 * 1024;
        let display_text = if body_text.len() > MAX_PREVIEW_RENDER_BYTES {
            let mut end = MAX_PREVIEW_RENDER_BYTES;
            while end > 0 && !body_text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}…", &body_text[..end])
        } else {
            body_text.to_owned()
        };
        content = content.child(text_box.child(display_text));
    }

    let mut shell = div()
        .flex_1()
        .h_full()
        .min_w_0()
        .rounded(scale.radius(14.0))
        .bg(glass.island_right_bg)
        .border(px(0.75))
        .border_color(glass.island_right_border)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .px(scale.px(14.0))
                .py(scale.px(10.0))
                .border_b(px(1.0))
                .border_color(glass.divider)
                .flex()
                .items_center()
                .justify_between()
                .gap(scale.px(8.0))
                .child(
                    div()
                        .text_size(scale.font(11.5))
                        .font_weight(ui_weight_bold(prefer_semibold))
                        .text_color(glass.text_secondary)
                        .child(if meta.subtitle.is_empty() {
                            format!("{} · {} B", meta.kind.as_str(), meta.byte_size)
                        } else {
                            format!("{} · {} B", meta.subtitle, meta.byte_size)
                        }),
                )
                .when(meta.is_sensitive, |el| {
                    el.child(
                        div()
                            .px(scale.px(7.0))
                            .py(scale.px(2.0))
                            .rounded(scale.radius(6.0))
                            .bg(glass.accent_soft_bg)
                            .text_size(scale.font(10.0))
                            .text_color(glass.accent_text)
                            .child(copy.pick("凭据保护", "Protected")),
                    )
                }),
        )
        .child(content);

    if let Some(act) = actions {
        let fav_label = if meta.is_favorite {
            copy.unpin_favorite()
        } else {
            copy.pin_favorite()
        };
        let fav_icon = if meta.is_favorite {
            AppIcon::StarFill
        } else {
            AppIcon::Star
        };
        shell = shell.child(
            div()
                .w_full()
                .px(scale.px(12.0))
                .py(scale.px(10.0))
                .border_t(px(1.0))
                .border_color(glass.divider)
                .bg(glass.recessed_dock_bg)
                .flex()
                .items_center()
                .justify_between()
                .gap(scale.px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(scale.px(6.0))
                        .child(primary_cta_button(
                            "preview-paste-btn",
                            copy.paste_now(),
                            Some(AppIcon::Paste),
                            glass,
                            scale,
                            prefer_semibold,
                            act.on_paste,
                        ))
                        .child(secondary_pill_button(
                            "preview-copy-btn",
                            copy.copy_plain(),
                            Some(AppIcon::Copy),
                            false,
                            glass,
                            scale,
                            act.on_copy_plain,
                        ))
                        .when_some(act.on_run_ocr, |el, ocr_cb| {
                            el.child(secondary_pill_button(
                                "preview-ocr-btn",
                                copy.run_ocr(),
                                Some(AppIcon::ScanText),
                                false,
                                glass,
                                scale,
                                ocr_cb,
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(scale.px(6.0))
                        .child(secondary_pill_button(
                            "preview-fav-btn",
                            fav_label,
                            Some(fav_icon),
                            meta.is_favorite,
                            glass,
                            scale,
                            act.on_toggle_favorite,
                        ))
                        .child(danger_action_button(
                            "preview-del-btn",
                            copy.delete(),
                            Some(AppIcon::Trash),
                            glass,
                            scale,
                            prefer_semibold,
                            act.on_delete,
                        )),
                ),
        );
    }

    shell.into_any_element()
}
