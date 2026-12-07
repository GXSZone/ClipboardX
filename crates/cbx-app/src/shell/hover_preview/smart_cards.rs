//! Smart subtype body renderers (color swatches, URL query decomposition, JWT claims,
//! Unix timestamps, Base64 payloads, selectable code/text) and password-free `VaultRowMeta`
//! hover cards for `HoverPreviewPopupView`.

use std::rc::Rc;
use std::sync::Arc;

use cbx_model::{SmartSubtype, VaultRowMeta};
use cbx_ui_primitives::{
    SelectableTextSpec, ThemePalette, contrasting_fg_for_hex, mono_font_family, parse_hex_str_hsla,
    render_selectable_text_box, ui_font_family,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, ImageSource, ObjectFit, SharedString, StyledText, div, hsla,
    img, px,
};

use crate::history::preview::{
    compute_color_formats, format_unix_timestamp_with_offset, parse_url_parts, tokens_to_highlights,
};
use crate::i18n::current_locale;
use crate::platform_bridge::{primary_modifier_is_command, ui_weight_bold};
use crate::shell::hover_preview::HoverPreviewPopupView;
use crate::shell::hover_preview::spec::HOVER_CARD_RADIUS;
use crate::shell::hover_preview::view::HoverPreviewRenderParams;
use crate::t;

impl HoverPreviewPopupView {
    pub(super) fn render_text_subtype_body(
        &self,
        params: HoverPreviewRenderParams<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let HoverPreviewRenderParams {
            item,
            prep,
            image,
            copied_key,
            palette,
            ..
        } = params;
        let use_cmd = primary_modifier_is_command();

        match item.summary.subtype {
            SmartSubtype::Color => {
                let hex_str = &prep.color_hex;
                let swatch_bg = parse_hex_str_hsla(hex_str).unwrap_or(palette.accent_blue);
                let swatch_fg = contrasting_fg_for_hex(hex_str);
                let info = prep
                    .color_formats
                    .clone()
                    .unwrap_or_else(|| compute_color_formats(hex_str));
                let best_ratio = info.vs_white.max(info.vs_black);
                let wcag = format!("WCAG {best_ratio:.1}:1");

                let rows = [
                    ("HEX", info.hex.clone()),
                    ("RGB", info.rgb),
                    ("HSL", info.hsl),
                    ("OKLCH", info.oklch),
                ];
                let mut list = div().w_full().flex().flex_col().gap(px(2.5));
                for (idx, (k, v)) in rows.into_iter().enumerate() {
                    let key_id = SharedString::from(format!("hov-clr-{idx}"));
                    let key_click = key_id.clone();
                    let is_copied = copied_key == Some(key_id.as_ref());
                    let v_copy = v.clone();
                    list = list.child(
                        div()
                            .id(key_id)
                            .cursor_pointer()
                            .w_full()
                            .h(px(22.0))
                            .rounded(px(5.5))
                            .bg(if is_copied {
                                palette.accent_green_soft
                            } else {
                                palette.bg_code
                            })
                            .hover(|s| {
                                if is_copied {
                                    s
                                } else {
                                    s.bg(palette.bg_elevated)
                                }
                            })
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_text_with_feedback(key_click.clone(), v_copy.clone(), cx);
                            }))
                            .child(
                                div()
                                    .w(px(36.0))
                                    .flex_shrink_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_muted)
                                    .child(k),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(v),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(9.5))
                                    .text_color(if is_copied {
                                        palette.accent_green
                                    } else {
                                        palette.text_muted
                                    })
                                    .child(if is_copied {
                                        format!("{} ✓", t!("preview.copied"))
                                    } else {
                                        t!("preview.copy").into_owned()
                                    }),
                            ),
                    );
                }

                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .h(px(46.0))
                            .flex_shrink_0()
                            .rounded(px(8.0))
                            .bg(swatch_bg)
                            .px(px(10.0))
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
                                    .px(px(6.0))
                                    .py(px(2.0))
                                    .rounded(px(999.0))
                                    .bg(hsla(swatch_fg.h, swatch_fg.s, swatch_fg.l, 0.2))
                                    .font_family(mono_font_family())
                                    .text_size(px(9.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(swatch_fg)
                                    .child(wcag),
                            ),
                    )
                    .child(list)
                    .into_any_element()
            }
            SmartSubtype::Url => {
                let raw_url = item.full_text.trim();
                let parsed = prep
                    .url_parts
                    .clone()
                    .unwrap_or_else(|| parse_url_parts(raw_url));
                let mut param_rows = div().w_full().flex().flex_col().gap(px(3.5));
                for (idx, (k, v)) in parsed.params.iter().enumerate() {
                    let key_id = SharedString::from(format!("hov-url-p-{idx}"));
                    let key_click = key_id.clone();
                    let is_copied = copied_key == Some(key_id.as_ref());
                    let v_copy = v.clone();
                    let is_tracking = k.starts_with("utm_")
                        || matches!(
                            k.to_ascii_lowercase().as_str(),
                            "fbclid" | "gclid" | "spm" | "ref" | "igshid"
                        );
                    param_rows = param_rows.child(
                        div()
                            .id(key_id)
                            .cursor_pointer()
                            .w_full()
                            .flex_shrink_0()
                            .rounded(px(6.0))
                            .bg(if is_copied {
                                palette.accent_green_soft
                            } else {
                                palette.bg_elevated
                            })
                            .hover(|s| if is_copied { s } else { s.bg(palette.bg_hover) })
                            .px(px(8.0))
                            .py(px(4.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_text_with_feedback(key_click.clone(), v_copy.clone(), cx);
                            }))
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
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
                                    .text_color(if is_copied {
                                        palette.accent_green
                                    } else {
                                        palette.text_primary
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
                    .gap(px(6.0))
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .rounded(px(8.0))
                            .bg(palette.bg_code)
                            .px(px(9.0))
                            .py(px(7.0))
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .px(px(5.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(palette.accent_blue_soft)
                                            .font_family(mono_font_family())
                                            .text_size(px(8.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(palette.accent_blue)
                                            .child(parsed.scheme.to_uppercase()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(mono_font_family())
                                            .text_size(px(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(palette.text_primary)
                                            .truncate()
                                            .child(parsed.host),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .line_height(px(15.0))
                                    .text_color(palette.text_secondary)
                                    .child(prep.url_truncated.clone()),
                            ),
                    )
                    .when(!parsed.params.is_empty(), |el| el.child(param_rows))
                    .into_any_element()
            }
            SmartSubtype::Jwt => {
                let Some(decoded) = prep.jwt_parts.as_ref() else {
                    return div().into_any_element();
                };
                let payload_vis = prep.jwt_payload_vis.clone();
                let payload_hl = tokens_to_highlights(&prep.jwt_payload_tokens, palette);
                let is_zh = current_locale().to_ascii_lowercase().starts_with("zh");
                let status_text = match decoded.is_expired {
                    Some(false) => (
                        if is_zh { "● 有效" } else { "● Valid" },
                        palette.accent_green,
                    ),
                    Some(true) => (
                        if is_zh {
                            "● 已过期"
                        } else {
                            "● Expired"
                        },
                        palette.accent_red,
                    ),
                    None => ("Claims", palette.text_muted),
                };

                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .rounded(px(6.5))
                            .bg(palette.bg_code)
                            .px(px(8.0))
                            .py(px(4.5))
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
                                    .text_color(palette.text_secondary)
                                    .truncate()
                                    .child(format!(
                                        "{} · {}",
                                        decoded.alg, prep.jwt_header_compact
                                    )),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(status_text.1)
                                    .child(status_text.0),
                            ),
                    )
                    .child(
                        div()
                            .id("hover-jwt-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .rounded(px(8.0))
                            .bg(palette.bg_code)
                            .px(px(9.0))
                            .py(px(7.0))
                            .overflow_y_scroll()
                            .font_family(mono_font_family())
                            .text_size(px(10.5))
                            .line_height(px(15.0))
                            .text_color(palette.text_primary)
                            .child(StyledText::new(payload_vis).with_highlights(payload_hl)),
                    )
                    .into_any_element()
            }
            SmartSubtype::Timestamp => {
                let info = prep.timestamp_formats.clone().unwrap_or_else(|| {
                    format_unix_timestamp_with_offset(
                        item.full_text.trim(),
                        self.runtime.platform.system.local_utc_offset_seconds(),
                    )
                });
                let rows = [
                    (t!("preview.local_time").into_owned(), info.iso_local),
                    ("UTC".to_owned(), info.iso_utc),
                    ("Sec".to_owned(), info.seconds),
                    ("Ms".to_owned(), info.millis),
                ];
                let mut list = div().size_full().flex().flex_col().gap(px(4.0));
                for (idx, (k, v)) in rows.into_iter().enumerate() {
                    let key_id = SharedString::from(format!("hov-ts-{idx}"));
                    let key_click = key_id.clone();
                    let is_copied = copied_key == Some(key_id.as_ref());
                    let v_copy = v.clone();
                    list = list.child(
                        div()
                            .id(key_id)
                            .cursor_pointer()
                            .w_full()
                            .h(px(29.0))
                            .rounded(px(6.5))
                            .bg(if is_copied {
                                palette.accent_green_soft
                            } else {
                                palette.bg_code
                            })
                            .hover(|s| {
                                if is_copied {
                                    s
                                } else {
                                    s.bg(palette.bg_elevated)
                                }
                            })
                            .px(px(9.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.copy_text_with_feedback(key_click.clone(), v_copy.clone(), cx);
                            }))
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_muted)
                                    .child(k),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .text_color(if is_copied {
                                        palette.accent_green
                                    } else {
                                        palette.text_primary
                                    })
                                    .child(if is_copied {
                                        format!("{} ✓", t!("preview.copied"))
                                    } else {
                                        v
                                    }),
                            ),
                    );
                }
                list.into_any_element()
            }
            SmartSubtype::Base64 => {
                if let Some(decoded_img) = image {
                    return div()
                        .size_full()
                        .rounded(px(8.0))
                        .bg(palette.bg_code)
                        .p(px(8.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            img(ImageSource::Image(Arc::clone(&decoded_img)))
                                .max_w_full()
                                .max_h(px(148.0))
                                .rounded(px(6.0))
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element();
                }
                div()
                    .id("hover-b64-scroll")
                    .size_full()
                    .rounded(px(8.0))
                    .bg(palette.bg_code)
                    .px(px(9.0))
                    .py(px(7.0))
                    .overflow_y_scroll()
                    .font_family(mono_font_family())
                    .text_size(px(10.5))
                    .line_height(px(15.0))
                    .text_color(palette.text_primary)
                    .child(prep.base64_decoded_truncated.clone())
                    .into_any_element()
            }
            SmartSubtype::Json | SmartSubtype::Code | SmartSubtype::Plain => {
                let is_code = matches!(
                    item.summary.subtype,
                    SmartSubtype::Json | SmartSubtype::Code
                );
                let (scroll_id, box_id, pad_x, pad_y, font_px, line_px, font_family, feedback_key) =
                    if is_code {
                        (
                            "hover-code-scroll",
                            "hover-code-selectable",
                            9.0,
                            7.0,
                            10.5,
                            15.5,
                            mono_font_family(),
                            "hov-copy-code",
                        )
                    } else {
                        (
                            "hover-plain-scroll",
                            "hover-plain-selectable",
                            10.0,
                            8.0,
                            11.5,
                            18.0,
                            ui_font_family(),
                            "hov-copy-plain",
                        )
                    };
                let weak_copy = cx.weak_entity();
                div()
                    .id(scroll_id)
                    .size_full()
                    .rounded(px(8.0))
                    .bg(palette.bg_code)
                    .px(px(pad_x))
                    .py(px(pad_y))
                    .overflow_hidden()
                    .child(render_selectable_text_box(
                        box_id,
                        &self.selectable_text,
                        SelectableTextSpec {
                            font_px,
                            line_px,
                            font_family: font_family.into(),
                            text_color: palette.text_primary,
                            primary_modifier_is_command: use_cmd,
                        },
                        Rc::new(move |sel, cx| {
                            let _ = weak_copy.update(cx, |this, cx| {
                                this.copy_text_with_feedback(feedback_key, sel, cx);
                            });
                        }),
                    ))
                    .into_any_element()
            }
        }
    }

    pub(super) fn render_vault_hover_card(
        &self,
        entry: &VaultRowMeta,
        copied_key: Option<&str>,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let copy_label = t!("preview.copy");
        let user_copy_chip = self.copy_micro_chip(
            "hov-vault-user",
            copy_label.as_ref(),
            entry.username.clone(),
            copied_key,
            palette,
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
            .rounded(px(HOVER_CARD_RADIUS))
            .font_family(ui_font_family())
            .text_color(palette.text_primary)
            .pt(px(10.0))
            .px(px(11.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.5))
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
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(entry.title.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(4.0))
                            .bg(palette.accent_amber_soft)
                            .font_family(mono_font_family())
                            .text_size(px(9.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.accent_amber)
                            .child("VAULT"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(7.5))
                    .bg(palette.bg_code)
                    .px(px(9.0))
                    .py(px(6.0))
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
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(entry.username.clone()),
                    )
                    .child(user_copy_chip),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(7.5))
                    .bg(palette.bg_code)
                    .px(px(9.0))
                    .py(px(5.5))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_family(mono_font_family())
                            .text_size(px(11.0))
                            .text_color(palette.text_muted)
                            .child("••••••••••••"),
                    )
                    .child(
                        div()
                            .font_family(mono_font_family())
                            .text_size(px(9.5))
                            .text_color(palette.accent_blue)
                            .child(seq_text),
                    ),
            )
            .when(!note_trimmed.is_empty(), |el| {
                el.child(
                    div()
                        .w_full()
                        .px(px(2.0))
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(note_trimmed.to_owned()),
                )
            })
            .into_any_element()
    }
}
