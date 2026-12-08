//! Compact borderless context-menu chip matrix exposing 13 one-click offline text cleaning
//! and developer identifier case conversion actions (`CORE_CLEANING`, `EXTENDED_CLEANING`,
//! and `DEVELOPER_NAMING`).

use std::rc::Rc;

use cbx_model::{ClipItemId, TextTransformKind};
use cbx_ui_primitives::{ThemePalette, mono_font_family, spx};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, MouseButton, Window, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::ContextMenuAction;

pub(crate) type ContextActionDispatch = Rc<dyn Fn(ContextMenuAction, &mut Window, &mut App)>;

const CLEAN_BLOCK_PAD_Y: f32 = 5.0;
const CLEAN_BLOCK_PAD_X: f32 = 6.5;
const CLEAN_HEADER_H: f32 = 11.5;
const CLEAN_HEADER_GAP: f32 = 4.5;
const CLEAN_CHIP_H: f32 = 19.0;
const CLEAN_ROW_GAP: f32 = 3.5;
const CLEAN_CHIP_GAP: f32 = 3.0;

/// Exact unscaled logical height (`90.0px` at `100%` UI scale) of the 13-action clean & transform
/// block, keeping even OCR-equipped text context menus (`406px`) within the `440px` panel height
/// without flipping upward on top-row right-clicks (`y = 24px`).
#[cfg(test)]
const CONTEXT_MENU_CLEAN_BLOCK_H: f32 = CLEAN_BLOCK_PAD_Y * 2.0
    + CLEAN_HEADER_H
    + CLEAN_HEADER_GAP
    + 3.0 * CLEAN_CHIP_H
    + 2.0 * CLEAN_ROW_GAP;

/// Computes the exact DPI-snapped logical height of the clean & transform block at `ui_scale`
/// so context-menu bottom flip geometry matches rendered element bounds pixel-for-pixel.
pub(super) fn compute_clean_transform_block_height(ui_scale: f32) -> f32 {
    let pad_y = spx(ui_scale, CLEAN_BLOCK_PAD_Y) * 2.0;
    let header_h = spx(ui_scale, CLEAN_HEADER_H);
    let header_gap = spx(ui_scale, CLEAN_HEADER_GAP);
    let rows_h = 3.0 * spx(ui_scale, CLEAN_CHIP_H) + 2.0 * spx(ui_scale, CLEAN_ROW_GAP);
    pad_y + header_h + header_gap + rows_h
}

pub(super) const fn transform_chip_id(kind: TextTransformKind) -> &'static str {
    match kind {
        TextTransformKind::Trim => "ctx-clean-trim",
        TextTransformKind::SingleLine => "ctx-clean-single-line",
        TextTransformKind::Lowercase => "ctx-clean-lower",
        TextTransformKind::Uppercase => "ctx-clean-upper",
        TextTransformKind::MergePdfLines => "ctx-clean-merge-pdf",
        TextTransformKind::DeduplicateSortLines => "ctx-clean-dedup-sort",
        TextTransformKind::EscapeQuotes => "ctx-clean-escape-quotes",
        TextTransformKind::UnescapeQuotes => "ctx-clean-unescape-quotes",
        TextTransformKind::CamelCase => "ctx-case-camel",
        TextTransformKind::PascalCase => "ctx-case-pascal",
        TextTransformKind::SnakeCase => "ctx-case-snake",
        TextTransformKind::KebabCase => "ctx-case-kebab",
        TextTransformKind::ScreamingSnakeCase => "ctx-case-screaming-snake",
    }
}

fn transform_chip_label(kind: TextTransformKind, zh: bool) -> String {
    match kind {
        TextTransformKind::Trim => {
            if zh {
                "去空白".to_owned()
            } else {
                "Trim".to_owned()
            }
        }
        TextTransformKind::SingleLine => {
            if zh {
                "合并单行".to_owned()
            } else {
                "1-Line".to_owned()
            }
        }
        TextTransformKind::Lowercase => {
            if zh {
                "转小写".to_owned()
            } else {
                "lower".to_owned()
            }
        }
        TextTransformKind::Uppercase => {
            if zh {
                "转大写".to_owned()
            } else {
                "UPPER".to_owned()
            }
        }
        TextTransformKind::CamelCase => "camel".to_owned(),
        TextTransformKind::PascalCase => "Pascal".to_owned(),
        TextTransformKind::SnakeCase => "snake".to_owned(),
        TextTransformKind::KebabCase => "kebab".to_owned(),
        TextTransformKind::ScreamingSnakeCase => "UPPER_".to_owned(),
        other => crate::t!(other.i18n_key()).into_owned(),
    }
}

fn render_transform_chip_row(
    id: ClipItemId,
    kinds: &[TextTransformKind],
    zh: bool,
    mono: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_action: &ContextActionDispatch,
) -> AnyElement {
    let mut row = div()
        .w_full()
        .h(px(spx(ui_scale, CLEAN_CHIP_H)))
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, CLEAN_CHIP_GAP)));

    for &kind in kinds {
        let btn_id = transform_chip_id(kind);
        let label = transform_chip_label(kind, zh);
        let cb = Rc::clone(on_action);
        row = row.child(
            div()
                .id(btn_id)
                .debug_selector(move || btn_id.to_owned())
                .cursor_pointer()
                .flex_1()
                .min_w_0()
                .h_full()
                .px(px(spx(ui_scale, 2.5)))
                .rounded(px(spx(ui_scale, 5.5)))
                .bg(palette.bg_subcard)
                .hover(|s| {
                    s.bg(palette.accent_blue_soft)
                        .text_color(palette.accent_blue)
                })
                .flex()
                .items_center()
                .justify_center()
                .when(mono, |el| el.font_family(mono_font_family()))
                .text_size(px(spx(ui_scale, if mono { 8.0 } else { 8.5 })))
                .line_height(px(spx(ui_scale, 11.5)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, win, cx| {
                    cb(ContextMenuAction::ClipCleanPaste { id, kind }, win, cx);
                })
                .child(div().truncate().child(label)),
        );
    }

    row.into_any_element()
}

/// Renders the three-row borderless text cleaning and developer identifier naming strip
/// inside the right-click context menu of text/rich-text history entries.
pub(crate) fn render_clean_paste_block(
    id: ClipItemId,
    zh: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_action: &ContextActionDispatch,
) -> AnyElement {
    let bold = ui_weight_bold();
    let clean_primary_title = if zh {
        "文本清洗直贴"
    } else {
        "Clean & Paste"
    };
    let sub_hint = format!(
        "{} · {}",
        crate::t!("transform.section_clean_ext"),
        crate::t!("transform.section_dev_case")
    );
    let total_h = compute_clean_transform_block_height(ui_scale);

    div()
        .id("ctx-clean-transform-block")
        .w_full()
        .h(px(total_h))
        .rounded(px(spx(ui_scale, 9.0)))
        .bg(palette.bg_surface)
        .py(px(spx(ui_scale, CLEAN_BLOCK_PAD_Y)))
        .px(px(spx(ui_scale, CLEAN_BLOCK_PAD_X)))
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(spx(ui_scale, CLEAN_HEADER_GAP)))
        .child(
            div()
                .w_full()
                .h(px(spx(ui_scale, CLEAN_HEADER_H)))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(ui_scale, 4.0)))
                .child(
                    div()
                        .text_size(px(spx(ui_scale, 8.6)))
                        .line_height(px(spx(ui_scale, CLEAN_HEADER_H)))
                        .font_weight(bold)
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(clean_primary_title),
                )
                .child(
                    div()
                        .text_size(px(spx(ui_scale, 7.8)))
                        .line_height(px(spx(ui_scale, CLEAN_HEADER_H)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_placeholder)
                        .truncate()
                        .child(sub_hint),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(spx(ui_scale, CLEAN_ROW_GAP)))
                .child(render_transform_chip_row(
                    id,
                    TextTransformKind::CORE_CLEANING,
                    zh,
                    false,
                    ui_scale,
                    palette,
                    on_action,
                ))
                .child(render_transform_chip_row(
                    id,
                    TextTransformKind::EXTENDED_CLEANING,
                    zh,
                    false,
                    ui_scale,
                    palette,
                    on_action,
                ))
                .child(render_transform_chip_row(
                    id,
                    TextTransformKind::DEVELOPER_NAMING,
                    zh,
                    true,
                    ui_scale,
                    palette,
                    on_action,
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn clean_transform_strip_covers_all_13_kinds_with_unique_ids_and_exact_budget() {
        let mut ids = BTreeSet::new();
        let all_kinds: Vec<TextTransformKind> = TextTransformKind::CORE_CLEANING
            .iter()
            .chain(TextTransformKind::EXTENDED_CLEANING.iter())
            .chain(TextTransformKind::DEVELOPER_NAMING.iter())
            .copied()
            .collect();
        assert_eq!(all_kinds.len(), 13);
        for kind in all_kinds {
            assert!(ids.insert(transform_chip_id(kind)));
            assert!(!transform_chip_label(kind, true).is_empty());
            assert!(!transform_chip_label(kind, false).is_empty());
        }
        assert_eq!(CONTEXT_MENU_CLEAN_BLOCK_H, 90.0);
        assert_eq!(compute_clean_transform_block_height(1.0), 90.0);
    }
}
