//! Adaptive card geometry, CJK line-wrapping estimation, and selectable-text extraction
//! for the pooled slim-mode hover preview popup.

use cbx_model::{AppConfig, ClipKind, SmartSubtype};
pub use cbx_shell_fsm::HOVER_CARD_GAP;

use crate::history::HoverPreviewContent;
use crate::history::preview::clamp_textarea_preview_text;

/// Fixed outer visual canvas width of the pooled hover preview window (`340px`).
pub const HOVER_POPUP_CANVAS_WIDTH: f32 = 340.0;

/// Fixed outer visual canvas height of the pooled hover preview window.
pub const HOVER_POPUP_CANVAS_HEIGHT: f32 = AppConfig::HOVER_PREVIEW_HEIGHT_MAX;

/// Pure-image full-bleed preview bounds when no OCR strip is attached.
pub const HOVER_IMG_MAX_WIDTH: f32 = 260.0;
pub const HOVER_IMG_MAX_HEIGHT: f32 = 180.0;
pub const HOVER_IMG_MIN_SIDE: f32 = 36.0;

/// Corner radius of the rounded hover preview card.
pub const HOVER_CARD_RADIUS: f32 = 12.0;

/// Logical dimensions of the active rounded preview card inside the pooled canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverCardGeometry {
    pub card_w: f32,
    pub card_h: f32,
}

/// Complete render specification passed to `HoverPreviewPopupView`.
#[derive(Clone)]
pub struct HoverPreviewSpec {
    pub content: HoverPreviewContent,
    pub geometry: HoverCardGeometry,
    pub opened_on_left: bool,
    pub anchor_row_center_y: i32,
}

/// Estimates visual wrapped line count for mixed CJK/ASCII text inside a line budget measured
/// in full-width CJK character units.
fn estimate_hover_wrapped_lines(text: &str, max_units_per_line: f32) -> usize {
    let budget = max_units_per_line.max(8.0);
    let mut total_lines: usize = 0;

    for raw_line in text.split('\n') {
        let trimmed = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if trimmed.is_empty() {
            total_lines += 1;
            continue;
        }
        let mut units = 0.0_f32;
        for ch in trimmed.chars() {
            units += if ch == '\t' {
                2.0
            } else if ch.is_ascii() {
                0.58
            } else {
                1.0
            };
        }
        total_lines += ((units / budget).ceil() as usize).max(1);
    }

    total_lines.max(1)
}

/// Returns whether a hover preview card supports vertical resizing via the bottom drag handle.
pub fn hover_content_supports_custom_height(content: &HoverPreviewContent) -> bool {
    match content {
        HoverPreviewContent::Clip { item, image, .. } => match item.summary.kind {
            ClipKind::Image => !item.summary.ocr_text.trim().is_empty(),
            ClipKind::Files => true,
            ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
                SmartSubtype::Color | SmartSubtype::Timestamp => false,
                SmartSubtype::Base64 => image.is_none(),
                SmartSubtype::Plain
                | SmartSubtype::Code
                | SmartSubtype::Json
                | SmartSubtype::Url
                | SmartSubtype::Jwt => true,
            },
        },
        HoverPreviewContent::Vault(_) => false,
    }
}

/// Computes adaptive card dimensions and applies an optional user-persisted height override when
/// the card type supports vertical resizing.
pub fn compute_spec_geometry_with_height(
    content: &HoverPreviewContent,
    custom_height: Option<f32>,
) -> HoverCardGeometry {
    let mut geom = compute_spec_geometry(content);
    if hover_content_supports_custom_height(content)
        && let Some(h) = custom_height.filter(|v| v.is_finite())
    {
        geom.card_h = AppConfig::clamp_hover_preview_height(h).min(HOVER_POPUP_CANVAS_HEIGHT);
    }
    geom
}

/// Computes aspect-preserving dimensions for full-bleed image-only hover preview cards.
pub fn compute_hover_image_geometry(orig_w: u32, orig_h: u32) -> HoverCardGeometry {
    let w = orig_w.max(1) as f32;
    let h = orig_h.max(1) as f32;
    let scale = (HOVER_IMG_MAX_WIDTH / w).min(HOVER_IMG_MAX_HEIGHT / h);
    let fitted_w = (w * scale)
        .round()
        .clamp(HOVER_IMG_MIN_SIDE, HOVER_IMG_MAX_WIDTH);
    let fitted_h = (h * scale)
        .round()
        .clamp(HOVER_IMG_MIN_SIDE, HOVER_IMG_MAX_HEIGHT);
    HoverCardGeometry {
        card_w: fitted_w,
        card_h: fitted_h,
    }
}

/// Computes adaptive card dimensions for any clipboard item or unlocked vault row metadata.
pub fn compute_spec_geometry(content: &HoverPreviewContent) -> HoverCardGeometry {
    match content {
        HoverPreviewContent::Clip {
            item,
            prepared,
            image,
            image_orig_dims,
        } => match item.summary.kind {
            ClipKind::Image => {
                if item.summary.ocr_text.trim().is_empty() {
                    let (w, h) = *image_orig_dims;
                    compute_hover_image_geometry(w, h)
                } else {
                    HoverCardGeometry {
                        card_w: 320.0,
                        card_h: 296.0,
                    }
                }
            }
            ClipKind::Files => {
                let rows = prepared.file_entries.len().clamp(1, 5) as f32;
                let has_ocr = !item.summary.ocr_text.trim().is_empty();
                let ocr_extra = if has_ocr { 104.0 } else { 0.0 };
                let h = (66.0 + rows * 31.0 + ocr_extra).clamp(110.0, 296.0);
                HoverCardGeometry {
                    card_w: 320.0,
                    card_h: h,
                }
            }
            ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
                SmartSubtype::Color => HoverCardGeometry {
                    card_w: 296.0,
                    card_h: 186.0,
                },
                SmartSubtype::Url => {
                    let param_rows = prepared
                        .url_parts
                        .as_ref()
                        .map_or(0, |p| p.params.len())
                        .min(4) as f32;
                    let h = if param_rows == 0.0 {
                        144.0
                    } else {
                        (152.0 + param_rows * 26.0).clamp(178.0, 268.0)
                    };
                    HoverCardGeometry {
                        card_w: 320.0,
                        card_h: h,
                    }
                }
                SmartSubtype::Jwt => HoverCardGeometry {
                    card_w: 332.0,
                    card_h: 248.0,
                },
                SmartSubtype::Timestamp => HoverCardGeometry {
                    card_w: 308.0,
                    card_h: 176.0,
                },
                SmartSubtype::Base64 => {
                    if image.is_some() {
                        HoverCardGeometry {
                            card_w: 280.0,
                            card_h: 204.0,
                        }
                    } else {
                        HoverCardGeometry {
                            card_w: 320.0,
                            card_h: 204.0,
                        }
                    }
                }
                SmartSubtype::Json | SmartSubtype::Code => {
                    let wrapped = if prepared.code_visible.is_empty() {
                        prepared.code_total_lines
                    } else {
                        estimate_hover_wrapped_lines(&prepared.code_visible, 28.0)
                    };
                    let lines = wrapped.max(prepared.code_total_lines).clamp(3, 14) as f32;
                    let h = (76.0 + lines * 16.5).round().clamp(128.0, 316.0);
                    HoverCardGeometry {
                        card_w: 340.0,
                        card_h: h,
                    }
                }
                SmartSubtype::Plain => {
                    let sample = if prepared.plain_truncated.is_empty() {
                        item.summary.preview_text.as_str()
                    } else {
                        prepared.plain_truncated.as_str()
                    };
                    let est_wrapped =
                        estimate_hover_wrapped_lines(sample, 23.0).max(prepared.line_count);
                    let lines = est_wrapped.clamp(2, 13) as f32;
                    let rtf_extra = if item.summary.kind == ClipKind::RichText {
                        6.0
                    } else {
                        0.0
                    };
                    let h = (76.0 + lines * 18.0 + rtf_extra)
                        .round()
                        .clamp(112.0, 316.0);
                    HoverCardGeometry {
                        card_w: 320.0,
                        card_h: h,
                    }
                }
            },
        },
        HoverPreviewContent::Vault(entry) => {
            let has_note = !entry.note.trim().is_empty();
            HoverCardGeometry {
                card_w: 296.0,
                card_h: if has_note { 178.0 } else { 148.0 },
            }
        }
    }
}

/// Extracts bounded selectable body text for the hover popup's read-only `TextareaState`.
pub(super) fn extract_hover_selectable_text(
    spec: &HoverPreviewSpec,
    mask_sensitive: bool,
) -> String {
    let raw = match &spec.content {
        HoverPreviewContent::Clip { item, prepared, .. } => {
            if mask_sensitive && let Some(sensitive) = prepared.semantic.sensitive.as_ref() {
                return sensitive.masked_preview.clone();
            }
            match item.summary.kind {
                ClipKind::Text | ClipKind::RichText => match item.summary.subtype {
                    SmartSubtype::Plain => prepared.plain_truncated.as_str(),
                    SmartSubtype::Code | SmartSubtype::Json => prepared.code_visible.as_str(),
                    SmartSubtype::Base64 => prepared.base64_decoded_truncated.as_str(),
                    _ => "",
                },
                ClipKind::Image | ClipKind::Files => item.summary.ocr_text.trim(),
            }
        }
        HoverPreviewContent::Vault(_) => "",
    };
    clamp_textarea_preview_text(raw)
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use cbx_model::{ClipItem, ClipItemId, ClipSummary, VaultEntryId, VaultRowMeta};

    use super::*;
    use crate::history::preview::PreparedPreview;

    fn dummy_clip_item(kind: ClipKind, subtype: SmartSubtype, text: &str) -> ClipItem {
        ClipItem {
            summary: ClipSummary {
                id: ClipItemId(1),
                kind,
                subtype,
                content_hash: "h".to_owned(),
                preview_text: text.lines().next().unwrap_or("").to_owned(),
                alias: String::new(),
                ocr_text: String::new(),
                source_app_name: Some("Code".to_owned()),
                byte_size: text.len() as u64,
                is_pinned: false,
                pin_order: None,
                group_id: None,
                created_at_ms: 0,
                updated_at_ms: 0,
                meta_json: "{}".to_owned(),
                use_count: 1,
                thumb_ref: None,
                detected_lang: Some("rust".to_owned()),
                sync_uuid: String::new(),
                derived_text: None,
                has_native_formats: false,
                tags: Vec::new(),
                match_snippet: None,
            },
            full_text: text.to_owned(),
            payload_inline: None,
            blob_ref: None,
            formats: Vec::new(),
        }
    }

    #[test]
    fn computes_aspect_preserving_image_dimensions() {
        let g16_9 = compute_hover_image_geometry(1920, 1080);
        assert_eq!(g16_9.card_w, 260.0);
        assert_eq!(g16_9.card_h, 146.0);

        let g1_1 = compute_hover_image_geometry(1024, 1024);
        assert_eq!(g1_1.card_w, 180.0);
        assert_eq!(g1_1.card_h, 180.0);

        let g9_16 = compute_hover_image_geometry(1080, 1920);
        assert_eq!(g9_16.card_w, 101.0);
        assert_eq!(g9_16.card_h, 180.0);

        let g32_9 = compute_hover_image_geometry(3840, 1080);
        assert_eq!(g32_9.card_w, 260.0);
        assert_eq!(g32_9.card_h, 73.0);
    }

    #[test]
    fn computes_bounded_adaptive_geometry_for_clip_and_vault_kinds() {
        let short_txt = dummy_clip_item(ClipKind::Text, SmartSubtype::Plain, "hello");
        let prep_short = PreparedPreview::from_item(&short_txt);
        let g_short = compute_spec_geometry(&HoverPreviewContent::Clip {
            item: Rc::new(short_txt),
            prepared: Rc::new(prep_short),
            image: None,
            image_orig_dims: (0, 0),
        });
        assert_eq!(g_short.card_w, 320.0);
        assert!(g_short.card_h >= 104.0 && g_short.card_h <= HOVER_POPUP_CANVAS_HEIGHT);

        let long_code = dummy_clip_item(
            ClipKind::Text,
            SmartSubtype::Code,
            &(0..50)
                .map(|i| format!("let line_{i} = {i};"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        let prep_code = PreparedPreview::from_item(&long_code);
        let g_code = compute_spec_geometry(&HoverPreviewContent::Clip {
            item: Rc::new(long_code),
            prepared: Rc::new(prep_code),
            image: None,
            image_orig_dims: (0, 0),
        });
        assert_eq!(g_code.card_w, 340.0);
        assert!(g_code.card_h <= HOVER_POPUP_CANVAS_HEIGHT);

        let vault_meta = VaultRowMeta {
            id: VaultEntryId(3),
            title: "GitHub".to_owned(),
            username: "octocat".to_owned(),
            note: "work".to_owned(),
            auto_submit: true,
            pinyin_index: "github".to_owned(),
            updated_at_ms: 0,
        };
        let g_vault = compute_spec_geometry(&HoverPreviewContent::Vault(Rc::new(vault_meta)));
        assert_eq!(g_vault.card_w, 296.0);
        assert_eq!(g_vault.card_h, 178.0);
    }

    #[test]
    fn cjk_wrapping_and_custom_height_override_work_as_expected() {
        let cjk_text = "今天认识新朋友的速度太快，主页的小按钮暂时进入休息模式了。\n大家不用愁，先在下面随便聊聊互相留个印象，等恢复后再一起交流。";
        let item = dummy_clip_item(ClipKind::Text, SmartSubtype::Plain, cjk_text);
        let prep = PreparedPreview::from_item(&item);
        let content = HoverPreviewContent::Clip {
            item: Rc::new(item),
            prepared: Rc::new(prep),
            image: None,
            image_orig_dims: (0, 0),
        };
        let adaptive = compute_spec_geometry(&content);
        assert!(adaptive.card_h >= 148.0);

        let overridden = compute_spec_geometry_with_height(&content, Some(380.0));
        assert_eq!(overridden.card_h, 380.0);

        let clamped_high = compute_spec_geometry_with_height(&content, Some(999.0));
        assert_eq!(clamped_high.card_h, HOVER_POPUP_CANVAS_HEIGHT);

        let clamped_low = compute_spec_geometry_with_height(&content, Some(80.0));
        assert_eq!(clamped_low.card_h, AppConfig::HOVER_PREVIEW_HEIGHT_MIN);

        let img_item = dummy_clip_item(ClipKind::Image, SmartSubtype::Plain, "");
        let img_prep = PreparedPreview::from_item(&img_item);
        let pure_img = HoverPreviewContent::Clip {
            item: Rc::new(img_item),
            prepared: Rc::new(img_prep),
            image: None,
            image_orig_dims: (1920, 1080),
        };
        assert!(!hover_content_supports_custom_height(&pure_img));
        assert_eq!(
            compute_spec_geometry_with_height(&pure_img, Some(380.0)).card_h,
            146.0
        );
    }
}
