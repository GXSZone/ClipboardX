//! Offline word-segmentation ("word explode") interactive state, cached token buffer,
//! range multi-selection logic, and borderless Bento token-stream renderer.

use std::rc::Rc;

use cbx_engine::{explode_text_tokens, join_selected_token_indices};
use cbx_model::{
    ClipItem, ClipItemId, ClipKind, ExplodedWordResult, WordExplodeJoinMode, WordExplodeMode,
    WordTokenKind,
};
use cbx_ui_primitives::{
    ThemePalette, is_blind_dragging, mono_font_family, reset_blind_drag_click_guard, spx,
    was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, MouseButton, SharedString, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::{AppAction, SnippetCopyAction, StringAction};

#[derive(Clone)]
struct CachedExplosion {
    item_id: ClipItemId,
    mode: WordExplodeMode,
    text_sig: u64,
    result: Rc<ExplodedWordResult>,
}

/// Interactive selection and memoized token cache for the offline word-explode preview mode.
#[derive(Clone, Default)]
pub struct WordExplodeState {
    pub active_item_id: Option<ClipItemId>,
    pub enabled: bool,
    pub mode: WordExplodeMode,
    pub join_mode: WordExplodeJoinMode,
    pub selected_indices: Vec<usize>,
    pub last_clicked_index: Option<usize>,
    cached: Option<CachedExplosion>,
}

impl WordExplodeState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active_for(&self, item: &ClipItem) -> bool {
        self.enabled && is_explodable_clip(item)
    }

    /// Synchronizes active item tracking when the selected history row changes, clearing stale
    /// token selections whenever `item_id` differs and warming the token cache on demand.
    pub fn sync_for_item(&mut self, item: Option<&ClipItem>) {
        let Some(clip) = item else {
            self.active_item_id = None;
            self.selected_indices.clear();
            self.last_clicked_index = None;
            return;
        };
        if self.active_item_id != Some(clip.summary.id) {
            self.active_item_id = Some(clip.summary.id);
            self.selected_indices.clear();
            self.last_clicked_index = None;
        }
        if self.enabled && is_explodable_clip(clip) {
            let _ = self.ensure_exploded(clip);
        }
    }

    pub fn toggle_for_item(&mut self, item: &ClipItem) {
        if !is_explodable_clip(item) {
            self.enabled = false;
            self.selected_indices.clear();
            self.last_clicked_index = None;
            return;
        }
        self.enabled = !self.enabled;
        self.active_item_id = Some(item.summary.id);
        self.selected_indices.clear();
        self.last_clicked_index = None;
        if self.enabled {
            let _ = self.ensure_exploded(item);
        }
    }

    pub fn set_mode(&mut self, mode: WordExplodeMode, item: Option<&ClipItem>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        self.selected_indices.clear();
        self.last_clicked_index = None;
        if self.enabled
            && let Some(clip) = item.filter(|it| is_explodable_clip(it))
        {
            let _ = self.ensure_exploded(clip);
        }
    }

    pub fn set_join_mode(&mut self, join_mode: WordExplodeJoinMode) {
        self.join_mode = join_mode;
    }

    /// Toggles a single token chip or selects an inclusive index span when `shift_held` is true.
    pub fn handle_token_click(&mut self, token_index: usize, shift_held: bool) {
        let token_count = self.cached.as_ref().map_or(0, |c| c.result.tokens.len());
        if token_index >= token_count {
            return;
        }
        if shift_held && let Some(anchor) = self.last_clicked_index.filter(|&a| a < token_count) {
            let lo = anchor.min(token_index);
            let hi = anchor.max(token_index);
            for idx in lo..=hi {
                if let Err(pos) = self.selected_indices.binary_search(&idx) {
                    self.selected_indices.insert(pos, idx);
                }
            }
            self.last_clicked_index = Some(token_index);
            return;
        }

        match self.selected_indices.binary_search(&token_index) {
            Ok(pos) => {
                self.selected_indices.remove(pos);
            }
            Err(insert_pos) => {
                self.selected_indices.insert(insert_pos, token_index);
            }
        }
        self.last_clicked_index = Some(token_index);
    }

    pub fn select_all(&mut self) {
        let token_count = self.cached.as_ref().map_or(0, |c| c.result.tokens.len());
        self.selected_indices = (0..token_count).collect();
        self.last_clicked_index = token_count.checked_sub(1);
    }

    pub fn clear_selection(&mut self) {
        self.selected_indices.clear();
        self.last_clicked_index = None;
    }

    /// Returns the memoized segmentation result for `(item.id, self.mode)`, recomputing only when
    /// the item identifier, segmentation mode, or text content signature changes.
    pub fn ensure_exploded(&mut self, item: &ClipItem) -> Rc<ExplodedWordResult> {
        let text = effective_explodable_text(item);
        let sig = fast_text_signature(text);
        if let Some(hit) = self
            .cached
            .as_ref()
            .filter(|c| c.item_id == item.summary.id && c.mode == self.mode && c.text_sig == sig)
        {
            return Rc::clone(&hit.result);
        }

        let exploded = Rc::new(explode_text_tokens(text, self.mode));
        let max_len = exploded.tokens.len();
        self.selected_indices.retain(|&idx| idx < max_len);
        if self.last_clicked_index.is_some_and(|last| last >= max_len) {
            self.last_clicked_index = None;
        }
        self.cached = Some(CachedExplosion {
            item_id: item.summary.id,
            mode: self.mode,
            text_sig: sig,
            result: Rc::clone(&exploded),
        });
        exploded
    }

    pub fn cached_result_for(&self, item: &ClipItem) -> Option<Rc<ExplodedWordResult>> {
        let sig = fast_text_signature(effective_explodable_text(item));
        self.cached
            .as_ref()
            .filter(|c| c.item_id == item.summary.id && c.mode == self.mode && c.text_sig == sig)
            .map(|c| Rc::clone(&c.result))
    }

    pub fn joined_selected_text(&self) -> String {
        let Some(cached) = self.cached.as_ref() else {
            return String::new();
        };
        join_selected_token_indices(
            &cached.result.tokens,
            &self.selected_indices,
            self.join_mode,
        )
    }
}

fn is_explodable_clip(item: &ClipItem) -> bool {
    matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText)
}

fn effective_explodable_text(item: &ClipItem) -> &str {
    item.summary
        .derived_text
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(item.full_text.as_str())
}

fn fast_text_signature(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    hash ^= text.len() as u64;
    hash = hash.wrapping_mul(0x0100_0000_01b3);
    for &byte in text.as_bytes().iter().take(65_536) {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Read-only view projection passed into [`render_word_explode_main`].
pub struct WordExplodeRenderData<'a> {
    pub mode: WordExplodeMode,
    pub join_mode: WordExplodeJoinMode,
    pub exploded: &'a ExplodedWordResult,
    pub selected_indices: &'a [usize],
}

pub type WordModeChangeAction = Rc<dyn Fn(WordExplodeMode, &mut App)>;
pub type WordJoinModeChangeAction = Rc<dyn Fn(WordExplodeJoinMode, &mut App)>;
pub type WordTokenClickAction = Rc<dyn Fn(usize, bool, &mut App)>;

/// Interactive callbacks driving the word-explode preview surface.
#[derive(Clone)]
pub struct WordExplodeCallbacks {
    pub on_toggle: AppAction,
    pub on_set_mode: WordModeChangeAction,
    pub on_set_join_mode: WordJoinModeChangeAction,
    pub on_click_token: WordTokenClickAction,
    pub on_select_all: AppAction,
    pub on_clear_selection: AppAction,
    pub on_paste_joined: StringAction,
}

/// Renders the full word-explode preview body: segmentation/join mode controls, scrollable token
/// capsule stream with Shift-range selection, and live joined preview action bar.
pub(super) fn render_word_explode_main(
    data: &WordExplodeRenderData<'_>,
    copied_badge: Option<&str>,
    ui_scale: f32,
    palette: &ThemePalette,
    word_cb: &WordExplodeCallbacks,
    on_copy_snippet: &SnippetCopyAction,
) -> AnyElement {
    let selected_count = data.selected_indices.len();
    let has_selection = selected_count > 0;
    let joined_text = if has_selection {
        join_selected_token_indices(&data.exploded.tokens, data.selected_indices, data.join_mode)
    } else {
        String::new()
    };

    let controls_bar = render_controls_strip(data, ui_scale, palette, word_cb);

    let mut token_wrap = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(spx(ui_scale, 5.0)));

    for tok in &data.exploded.tokens {
        let tok_idx = tok.index;
        let is_selected = data.selected_indices.binary_search(&tok_idx).is_ok();
        let is_code_or_num = matches!(
            tok.kind,
            WordTokenKind::Number | WordTokenKind::Symbol | WordTokenKind::AsciiWord
        );
        let (chip_bg, chip_fg, chip_weight) = if is_selected {
            (
                palette.accent_blue_soft,
                palette.accent_blue,
                ui_weight_bold(),
            )
        } else {
            let fg = match tok.kind {
                WordTokenKind::CjkWord => palette.text_primary,
                WordTokenKind::AsciiWord => palette.text_secondary,
                WordTokenKind::Number => palette.accent_amber_ink,
                WordTokenKind::Symbol => palette.accent_purple,
            };
            (palette.bg_control_secondary, fg, FontWeight::MEDIUM)
        };
        let chip_id = format!("word-explode-tok-{tok_idx}");
        let chip_sel = chip_id.clone();
        let on_tok = Rc::clone(&word_cb.on_click_token);

        token_wrap = token_wrap.child(
            div()
                .id(SharedString::from(chip_id))
                .debug_selector(move || chip_sel.clone())
                .cursor_pointer()
                .px(px(spx(ui_scale, 7.5)))
                .py(px(spx(ui_scale, 3.5)))
                .rounded(px(spx(ui_scale, 6.0)))
                .bg(chip_bg)
                .hover(|s| {
                    if is_selected {
                        s.opacity(0.90)
                    } else {
                        s.bg(palette.bg_hover)
                    }
                })
                .when(is_code_or_num && tok.kind != WordTokenKind::CjkWord, |el| {
                    el.font_family(mono_font_family())
                })
                .text_size(px(spx(ui_scale, 10.5)))
                .line_height(px(spx(ui_scale, 15.0)))
                .font_weight(chip_weight)
                .text_color(chip_fg)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    reset_blind_drag_click_guard();
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Left, move |ev, _, cx| {
                    cx.stop_propagation();
                    if !is_blind_dragging() && !was_blind_drag_consumed() {
                        on_tok(tok_idx, ev.modifiers.shift, cx);
                    }
                })
                .child(tok.text.clone()),
        );
    }

    let scroll_area = div()
        .id("word-explode-tokens-scroll")
        .debug_selector(|| "word-explode-tokens-scroll".to_owned())
        .flex_1()
        .w_full()
        .min_h_0()
        .rounded(px(spx(ui_scale, 10.0)))
        .bg(palette.bg_recessed)
        .py(px(spx(ui_scale, 9.0)))
        .px(px(spx(ui_scale, 10.0)))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 8.0)))
        .child(token_wrap)
        .when(data.exploded.truncated, |el| {
            el.child(
                div()
                    .w_full()
                    .rounded(px(spx(ui_scale, 6.0)))
                    .bg(palette.accent_amber_soft)
                    .px(px(spx(ui_scale, 8.0)))
                    .py(px(spx(ui_scale, 4.0)))
                    .text_size(px(spx(ui_scale, 9.5)))
                    .line_height(px(spx(ui_scale, 13.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_amber_ink)
                    .child(crate::t!("word_explode.truncated_hint").to_string()),
            )
        });

    let bottom_strip = if has_selection {
        let single_line_preview = joined_text.replace('\n', " ↵ ");
        let copy_active = copied_badge == Some("word-explode-copy-btn");
        let copy_label = if copy_active {
            format!("{} ✓", crate::t!("preview.copied"))
        } else {
            crate::t!("word_explode.copy_btn", count = selected_count).to_string()
        };
        let copy_cb = Rc::clone(on_copy_snippet);
        let copy_text = joined_text.clone();
        let paste_cb = Rc::clone(&word_cb.on_paste_joined);
        let paste_text = joined_text;

        div()
            .id("word-explode-selection-bar")
            .debug_selector(|| "word-explode-selection-bar".to_owned())
            .w_full()
            .flex_shrink_0()
            .rounded(px(spx(ui_scale, 9.0)))
            .bg(palette.bg_subcard)
            .py(px(spx(ui_scale, 6.0)))
            .px(px(spx(ui_scale, 9.0)))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(spx(ui_scale, 7.0)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_family(mono_font_family())
                    .text_size(px(spx(ui_scale, 10.0)))
                    .line_height(px(spx(ui_scale, 14.0)))
                    .text_color(palette.text_primary)
                    .truncate()
                    .child(single_line_preview),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(spx(ui_scale, 5.0)))
                    .child(
                        div()
                            .id("word-explode-copy-btn")
                            .debug_selector(|| "word-explode-copy-btn".to_owned())
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 24.0)))
                            .px(px(spx(ui_scale, 9.0)))
                            .rounded(px(spx(ui_scale, 6.0)))
                            .bg(if copy_active {
                                palette.accent_green_soft
                            } else {
                                palette.bg_control_secondary
                            })
                            .hover(|s| s.opacity(0.88))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if copy_active {
                                palette.accent_green_ink
                            } else {
                                palette.text_primary
                            })
                            .on_click(move |_, _, cx| {
                                if !was_blind_drag_consumed() {
                                    copy_cb(
                                        SharedString::from("word-explode-copy-btn"),
                                        copy_text.clone(),
                                        cx,
                                    );
                                }
                            })
                            .child(copy_label),
                    )
                    .child(
                        div()
                            .id("word-explode-paste-btn")
                            .debug_selector(|| "word-explode-paste-btn".to_owned())
                            .cursor_pointer()
                            .h(px(spx(ui_scale, 24.0)))
                            .px(px(spx(ui_scale, 10.0)))
                            .rounded(px(spx(ui_scale, 6.0)))
                            .bg(palette.accent_blue)
                            .hover(|s| s.opacity(0.92))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(ui_weight_bold())
                            .text_color(palette.accent_on_primary)
                            .on_click(move |_, _, _| {
                                if !was_blind_drag_consumed() {
                                    paste_cb(paste_text.clone());
                                }
                            })
                            .child(crate::t!("word_explode.paste_btn").to_string()),
                    ),
            )
            .into_any_element()
    } else {
        div()
            .w_full()
            .flex_shrink_0()
            .px(px(spx(ui_scale, 4.0)))
            .text_size(px(spx(ui_scale, 9.5)))
            .line_height(px(spx(ui_scale, 13.0)))
            .text_color(palette.text_muted)
            .child(crate::t!("word_explode.hint").to_string())
            .into_any_element()
    };

    div()
        .id("word-explode-main")
        .debug_selector(|| "word-explode-main".to_owned())
        .size_full()
        .min_h_0()
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 7.0)))
        .child(controls_bar)
        .child(scroll_area)
        .child(bottom_strip)
        .into_any_element()
}

fn render_controls_strip(
    data: &WordExplodeRenderData<'_>,
    ui_scale: f32,
    palette: &ThemePalette,
    word_cb: &WordExplodeCallbacks,
) -> AnyElement {
    let mut mode_track = div()
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(palette.bg_recessed)
        .p(px(spx(ui_scale, 2.0)))
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, 2.0)));

    for &m in WordExplodeMode::ALL {
        let active = data.mode == m;
        let id = match m {
            WordExplodeMode::Standard => "word-explode-mode-standard",
            WordExplodeMode::SplitIdentifiers => "word-explode-mode-split",
        };
        let cb = Rc::clone(&word_cb.on_set_mode);
        mode_track = mode_track.child(segment_pill(
            id,
            crate::t!(m.i18n_key()).to_string(),
            active,
            ui_scale,
            palette,
            move |cx| cb(m, cx),
        ));
    }

    let mut join_track = div()
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(palette.bg_recessed)
        .p(px(spx(ui_scale, 2.0)))
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, 2.0)));

    for &jm in WordExplodeJoinMode::ALL {
        let active = data.join_mode == jm;
        let id = match jm {
            WordExplodeJoinMode::Smart => "word-explode-join-smart",
            WordExplodeJoinMode::Space => "word-explode-join-space",
            WordExplodeJoinMode::Newline => "word-explode-join-newline",
        };
        let cb = Rc::clone(&word_cb.on_set_join_mode);
        join_track = join_track.child(segment_pill(
            id,
            crate::t!(jm.i18n_key()).to_string(),
            active,
            ui_scale,
            palette,
            move |cx| cb(jm, cx),
        ));
    }

    let on_all = Rc::clone(&word_cb.on_select_all);
    let on_clear = Rc::clone(&word_cb.on_clear_selection);
    let has_sel = !data.selected_indices.is_empty();

    div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 5.0)))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(spx(ui_scale, 5.0)))
                .child(mode_track)
                .child(join_track),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 4.0)))
                .child(
                    div()
                        .id("word-explode-select-all")
                        .debug_selector(|| "word-explode-select-all".to_owned())
                        .cursor_pointer()
                        .px(px(spx(ui_scale, 7.0)))
                        .py(px(spx(ui_scale, 3.0)))
                        .rounded(px(spx(ui_scale, 6.0)))
                        .bg(palette.bg_control_secondary)
                        .hover(|s| s.bg(palette.bg_hover))
                        .text_size(px(spx(ui_scale, 9.5)))
                        .line_height(px(spx(ui_scale, 13.0)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .on_click(move |_, _, cx| {
                            if !was_blind_drag_consumed() {
                                on_all(cx);
                            }
                        })
                        .child(crate::t!("word_explode.select_all").to_string()),
                )
                .when(has_sel, |el| {
                    el.child(
                        div()
                            .id("word-explode-clear-sel")
                            .debug_selector(|| "word-explode-clear-sel".to_owned())
                            .cursor_pointer()
                            .px(px(spx(ui_scale, 7.0)))
                            .py(px(spx(ui_scale, 3.0)))
                            .rounded(px(spx(ui_scale, 6.0)))
                            .bg(palette.bg_control_secondary)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(spx(ui_scale, 9.5)))
                            .line_height(px(spx(ui_scale, 13.0)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_muted)
                            .on_click(move |_, _, cx| {
                                if !was_blind_drag_consumed() {
                                    on_clear(cx);
                                }
                            })
                            .child(crate::t!("word_explode.clear_sel").to_string()),
                    )
                }),
        )
        .into_any_element()
}

fn segment_pill(
    id: &'static str,
    label: String,
    active: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let pill_shadows = palette.segmented_pill_shadows();
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .cursor_pointer()
        .px(px(spx(ui_scale, 7.0)))
        .py(px(spx(ui_scale, 2.5)))
        .rounded(px(spx(ui_scale, 5.5)))
        .bg(if active {
            palette.accent_blue_soft
        } else {
            gpui_kit::transparent_black()
        })
        .when(active, |el| el.shadow(pill_shadows))
        .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
        .text_size(px(spx(ui_scale, 9.5)))
        .line_height(px(spx(ui_scale, 13.0)))
        .font_weight(if active {
            ui_weight_bold()
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            palette.accent_blue
        } else {
            palette.text_muted
        })
        .on_click(move |_, _, cx| {
            if !was_blind_drag_consumed() {
                on_click(cx);
            }
        })
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use cbx_model::{ClipSummary, SmartSubtype};

    use super::*;

    fn sample_text_clip(id: i64, text: &str) -> ClipItem {
        ClipItem {
            summary: ClipSummary {
                id: ClipItemId(id),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Plain,
                content_hash: format!("h-{id}"),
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
    fn word_explode_state_handles_toggle_shift_range_and_item_switch() {
        let clip_a = sample_text_clip(1, "parseHTTPResponseURL 离线分词 2026");
        let clip_b = sample_text_clip(2, "another clip item");
        let mut state = WordExplodeState::new();

        state.toggle_for_item(&clip_a);
        assert!(state.is_active_for(&clip_a));
        let res_std = state.ensure_exploded(&clip_a);
        assert!(res_std.tokens.len() >= 3);

        state.handle_token_click(0, false);
        state.handle_token_click(2, true);
        assert_eq!(state.selected_indices, vec![0, 1, 2]);
        assert!(!state.joined_selected_text().is_empty());

        // Switching mode clears selection and splits camelCase identifier tokens.
        state.set_mode(WordExplodeMode::SplitIdentifiers, Some(&clip_a));
        assert!(state.selected_indices.is_empty());
        let res_split = state.ensure_exploded(&clip_a);
        assert!(res_split.tokens.len() > res_std.tokens.len());

        // Switching to a different clip item clears selection while keeping explode active.
        state.handle_token_click(1, false);
        assert_eq!(state.selected_indices, vec![1]);
        state.sync_for_item(Some(&clip_b));
        assert!(state.selected_indices.is_empty());
        assert_eq!(state.active_item_id, Some(ClipItemId(2)));
    }
}
