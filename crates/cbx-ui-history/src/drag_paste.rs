//! Order-preserving multi-selection state, row-icon drag pin reordering, and cross-application
//! OS-native drag-out (temporary PNG / file paths / text) for [`HistoryPanel`].

use std::collections::HashSet;
use std::path::PathBuf;

use cbx_domain::NativeDragBadgeVisual;
use cbx_domain::{ClipItemId, ClipKind, RgbColor, SmartSubtype};
use cbx_domain::{NativeDragData, NativeDragOutcome};
use cbx_ui_primitives::{ThemePalette, extract_color_swatch_hsla};
use gpui_kit::{Context, Hsla, MouseButton, MouseMoveEvent, MouseUpEvent, Rgba, Window};

use crate::preview::extract_file_paths_from_item;

use super::{HistoryPanel, NativeDragFlightGuard, PanelRequest, RowEntry};

pub(crate) fn should_activate_pressed_clip(
    pressed: Option<ClipItemId>,
    released: ClipItemId,
) -> bool {
    pressed == Some(released)
}

/// Concatenates non-empty text slices from multi-selected clips using `separator`.
pub(crate) fn merge_clip_texts(texts: &[String], separator: &str) -> String {
    texts
        .iter()
        .filter(|text| !text.is_empty())
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(separator)
}

/// Tracks multi-selected clipboard history items (`Ctrl/Cmd+Click` and `Shift+Arrow`)
/// while preserving selection order for deterministic merge-paste output.
#[derive(Debug, Default, Clone)]
pub(crate) struct MultiSelection {
    ids: HashSet<ClipItemId>,
    order: Vec<ClipItemId>,
    anchor_index: Option<usize>,
}

impl MultiSelection {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.ids.len()
    }

    /// Returns `true` when at least 1 clip item is explicitly checked in the multi-selection set.
    pub(crate) fn has_selection(&self) -> bool {
        !self.ids.is_empty()
    }

    /// Returns `true` when a clip row is neither top-pinned nor starred as a favorite,
    /// making it eligible for `Select All Unpinned` and `Clear Unpinned` bulk operations.
    pub(crate) fn is_clip_unprotected(summary: &cbx_domain::ClipSummary) -> bool {
        !summary.is_favorite && !summary.is_top_pinned()
    }

    /// Counts how many clip rows in `rows` are neither top-pinned nor favorited.
    pub(crate) fn count_unprotected_clips(rows: &[RowEntry]) -> usize {
        rows.iter()
            .filter(|row| matches!(row, RowEntry::Clip(s) if Self::is_clip_unprotected(s)))
            .count()
    }

    /// Returns `true` when `rows` contains at least one unprotected clip and every unprotected
    /// clip in `rows` is currently selected.
    pub(crate) fn are_all_unprotected_selected(&self, rows: &[RowEntry]) -> bool {
        let mut saw_unprotected = false;
        for row in rows {
            if let RowEntry::Clip(summary) = row
                && Self::is_clip_unprotected(summary)
            {
                saw_unprotected = true;
                if !self.ids.contains(&summary.id) {
                    return false;
                }
            }
        }
        saw_unprotected
    }

    /// Selects every unprotected (non-pinned, non-favorited) clip in `rows`, or clears the
    /// selection when all unprotected clips are already selected.
    pub(crate) fn toggle_all_unprotected(&mut self, rows: &[RowEntry]) -> usize {
        if self.are_all_unprotected_selected(rows) {
            self.clear();
            return 0;
        }
        self.clear();
        let mut first_ix = None;
        for (ix, row) in rows.iter().enumerate() {
            if let RowEntry::Clip(summary) = row
                && Self::is_clip_unprotected(summary)
                && self.ids.insert(summary.id)
            {
                self.order.push(summary.id);
                if first_ix.is_none() {
                    first_ix = Some(ix);
                }
            }
        }
        self.anchor_index = first_ix;
        self.ids.len()
    }

    /// Extends the selection across `[anchor..=target_index]` on `Shift+Click`, preserving any
    /// previously checked items while keeping insertion order deterministic.
    pub(crate) fn extend_click_range(
        &mut self,
        rows: &[RowEntry],
        fallback_anchor: Option<usize>,
        target_index: usize,
    ) {
        if rows.is_empty() {
            return;
        }
        let max_ix = rows.len() - 1;
        let clamped_target = target_index.min(max_ix);
        let anchor = self
            .anchor_index
            .or(fallback_anchor)
            .unwrap_or(clamped_target)
            .min(max_ix);
        self.anchor_index = Some(anchor);
        let (lo, hi) = if anchor <= clamped_target {
            (anchor, clamped_target)
        } else {
            (clamped_target, anchor)
        };
        for row in &rows[lo..=hi] {
            if let RowEntry::Clip(summary) = row
                && self.ids.insert(summary.id)
            {
                self.order.push(summary.id);
            }
        }
    }

    pub(crate) fn contains(&self, id: ClipItemId) -> bool {
        self.ids.contains(&id)
    }

    pub(crate) fn ordered_ids(&self) -> &[ClipItemId] {
        &self.order
    }

    pub(crate) fn clear(&mut self) -> bool {
        let had = !self.ids.is_empty() || self.anchor_index.is_some();
        self.ids.clear();
        self.order.clear();
        self.anchor_index = None;
        had
    }

    /// Toggles membership of `id` in the multi-selection set, recording `row_index` as the latest anchor.
    pub(crate) fn toggle(&mut self, id: ClipItemId, row_index: usize) {
        if self.ids.remove(&id) {
            self.order.retain(|existing| *existing != id);
            if self.ids.is_empty() {
                self.anchor_index = None;
            }
        } else {
            self.ids.insert(id);
            self.order.push(id);
            self.anchor_index = Some(row_index);
        }
    }

    /// Extends a contiguous `Shift+Up`/`Shift+Down` range selection from `anchor` through `target`
    /// across clip rows in `rows`.
    pub(crate) fn select_range(&mut self, rows: &[RowEntry], anchor: usize, target: usize) {
        if rows.is_empty() {
            return;
        }
        let max_ix = rows.len() - 1;
        let start_anchor = self.anchor_index.unwrap_or(anchor).min(max_ix);
        self.anchor_index = Some(start_anchor);
        let clamped_target = target.min(max_ix);
        let (lo, hi) = if start_anchor <= clamped_target {
            (start_anchor, clamped_target)
        } else {
            (clamped_target, start_anchor)
        };
        self.ids.clear();
        self.order.clear();
        for row in &rows[lo..=hi] {
            if let RowEntry::Clip(summary) = row
                && self.ids.insert(summary.id)
            {
                self.order.push(summary.id);
            }
        }
    }

    /// Drops any selected clip IDs that are no longer present in the refreshed list rows.
    pub(crate) fn retain_in_rows(&mut self, rows: &[RowEntry]) {
        if self.ids.is_empty() {
            return;
        }
        let live: HashSet<ClipItemId> = rows
            .iter()
            .filter_map(|row| match row {
                RowEntry::Clip(summary) => Some(summary.id),
                RowEntry::Vault(_) => None,
            })
            .collect();
        self.ids.retain(|id| live.contains(id));
        self.order.retain(|id| live.contains(id));
        if self.ids.is_empty() {
            self.anchor_index = None;
        }
    }
}

fn hsla_to_rgb24(color: Hsla) -> u32 {
    let rgba = Rgba::from(color);
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 16) | (g << 8) | b
}

fn code_language_badge_label(detected_lang: Option<&str>) -> &'static str {
    let Some(raw) = detected_lang.map(str::trim).filter(|s| !s.is_empty()) else {
        return "COD";
    };
    match raw.to_ascii_lowercase().as_str() {
        "rust" | "rs" => "RS",
        "sql" => "SQL",
        "python" | "py" => "PY",
        "typescript" | "ts" | "tsx" => "TS",
        "javascript" | "js" | "jsx" => "JS",
        "json" => "JSN",
        "html" | "htm" => "HTM",
        "css" | "scss" | "less" => "CSS",
        "go" | "golang" => "GO",
        "c" | "cpp" | "c++" | "cxx" | "cc" => "CPP",
        "csharp" | "c#" | "cs" => "C#",
        "java" => "JAV",
        "kotlin" | "kt" => "KT",
        "swift" => "SWF",
        "shell" | "bash" | "sh" | "zsh" | "powershell" | "ps1" => "SH",
        "toml" => "TML",
        "yaml" | "yml" => "YML",
        "xml" => "XML",
        "markdown" | "md" => "MD",
        _ => "COD",
    }
}

/// Resolves the 2–3 character uppercase `28×28` floating drag badge visual matching the dragged
/// item's content kind, smart subtype, detected language, and active theme palette.
pub(crate) fn build_native_drag_badge(
    kind: ClipKind,
    subtype: SmartSubtype,
    detected_lang: Option<&str>,
    preview_text: &str,
    meta_json: &str,
    palette: &ThemePalette,
) -> NativeDragBadgeVisual {
    match kind {
        ClipKind::Image => NativeDragBadgeVisual::new(
            "IMG",
            hsla_to_rgb24(palette.accent_green_soft),
            hsla_to_rgb24(palette.accent_green),
        ),
        ClipKind::Files => NativeDragBadgeVisual::new(
            "FIL",
            hsla_to_rgb24(palette.accent_amber_soft),
            hsla_to_rgb24(palette.accent_amber),
        ),
        ClipKind::Text | ClipKind::RichText => match subtype {
            SmartSubtype::Url => NativeDragBadgeVisual::new(
                "URL",
                hsla_to_rgb24(palette.accent_blue_soft),
                hsla_to_rgb24(palette.accent_blue),
            ),
            SmartSubtype::Color => {
                if let Some(swatch) = extract_color_swatch_hsla(preview_text, meta_json) {
                    let bg_rgb = hsla_to_rgb24(swatch);
                    let fg_rgb = if RgbColor::from_hex(bg_rgb).is_dark() {
                        0xFFFFFF
                    } else {
                        0x0F172A
                    };
                    NativeDragBadgeVisual::new("HEX", bg_rgb, fg_rgb)
                } else {
                    NativeDragBadgeVisual::new(
                        "HEX",
                        hsla_to_rgb24(palette.accent_purple_soft),
                        hsla_to_rgb24(palette.accent_purple),
                    )
                }
            }
            SmartSubtype::Json => NativeDragBadgeVisual::new(
                "JSN",
                hsla_to_rgb24(palette.accent_purple_soft),
                hsla_to_rgb24(palette.accent_purple),
            ),
            SmartSubtype::Jwt => NativeDragBadgeVisual::new(
                "JWT",
                hsla_to_rgb24(palette.accent_purple_soft),
                hsla_to_rgb24(palette.accent_purple),
            ),
            SmartSubtype::Code => NativeDragBadgeVisual::new(
                code_language_badge_label(detected_lang),
                hsla_to_rgb24(palette.accent_purple_soft),
                hsla_to_rgb24(palette.accent_purple),
            ),
            SmartSubtype::Timestamp => NativeDragBadgeVisual::new(
                "TS",
                hsla_to_rgb24(palette.accent_amber_soft),
                hsla_to_rgb24(palette.accent_amber),
            ),
            SmartSubtype::Base64 => NativeDragBadgeVisual::new(
                "B64",
                hsla_to_rgb24(palette.accent_amber_soft),
                hsla_to_rgb24(palette.accent_amber),
            ),
            SmartSubtype::Plain => {
                let label = if kind == ClipKind::RichText {
                    "RTF"
                } else {
                    "TXT"
                };
                NativeDragBadgeVisual::new(
                    label,
                    hsla_to_rgb24(palette.accent_blue_soft),
                    hsla_to_rgb24(palette.accent_blue),
                )
            }
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FilteredDraggablePaths {
    existing: Vec<PathBuf>,
    missing_count: usize,
}

#[derive(Debug, Clone)]
pub(super) struct PreparedNativeDrag {
    data: NativeDragData,
    badge: NativeDragBadgeVisual,
    missing_file_count: usize,
    used_thumb_fallback: bool,
}

/// Resolves image PNG bytes for native drag-out, trying `primary_ref` first and falling back to
/// a distinct readable `thumb_ref` when the primary blob is unavailable on disk.
fn resolve_image_drag_png_bytes(
    primary_ref: Option<&str>,
    thumb_ref: Option<&str>,
    mut load_blob: impl FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<(Vec<u8>, bool), String> {
    let mut last_err: Option<String> = None;
    if let Some(primary) = primary_ref {
        match load_blob(primary) {
            Ok(bytes) => return Ok((bytes, false)),
            Err(err) => last_err = Some(err),
        }
    }
    if let Some(thumb) = thumb_ref
        && primary_ref != Some(thumb)
    {
        match load_blob(thumb) {
            Ok(bytes) => return Ok((bytes, primary_ref.is_some())),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| "image blob reference missing".to_owned()))
}

/// Filters file paths for native drag-out, retaining remote UNC paths without synchronous
/// SMB `exists()` probes so dragging a network share entry never stalls the UI thread.
fn filter_draggable_file_paths(raw_paths: Vec<String>) -> FilteredDraggablePaths {
    let mut existing = Vec::with_capacity(raw_paths.len());
    let mut missing_count = 0_usize;
    for raw in raw_paths {
        if cbx_platform_shared::is_network_unc_path(&raw) {
            existing.push(PathBuf::from(raw));
        } else {
            let p = PathBuf::from(raw);
            if p.exists() {
                existing.push(p);
            } else {
                missing_count = missing_count.saturating_add(1);
            }
        }
    }
    FilteredDraggablePaths {
        existing,
        missing_count,
    }
}

fn prepare_native_drag_payload_off_thread(
    history: &dyn cbx_ipc::host::HistoryQueryPort,
    desktop: &dyn cbx_ipc::host::DesktopPort,
    palette: &ThemePalette,
    id: ClipItemId,
    cached_item: Option<cbx_domain::ClipItem>,
) -> Result<(PreparedNativeDrag, cbx_domain::ClipSummary), String> {
    let item = match cached_item {
        Some(it) => it,
        None => history.load_cold_clip(id).map_err(|err| err.to_string())?,
    };
    let summary = item.summary.clone();
    let badge = build_native_drag_badge(
        item.summary.kind,
        item.summary.subtype,
        item.summary.detected_lang.as_deref(),
        &item.summary.preview_text,
        &item.summary.meta_json,
        palette,
    );
    let mut missing_file_count = 0_usize;
    let mut used_thumb_fallback = false;
    let data = match item.summary.kind {
        ClipKind::Files => {
            let filtered = filter_draggable_file_paths(extract_file_paths_from_item(&item));
            missing_file_count = filtered.missing_count;
            if filtered.existing.is_empty() {
                NativeDragData::Text(item.full_text)
            } else {
                NativeDragData::Files(filtered.existing)
            }
        }
        ClipKind::Image => {
            let (png_bytes, fell_back) = resolve_image_drag_png_bytes(
                item.primary_blob_ref(),
                item.summary.thumb_ref.as_deref(),
                |hash| {
                    history
                        .load_blob_png(hash.to_owned())
                        .map_err(|err| err.to_string())
                },
            )?;
            used_thumb_fallback = fell_back;
            let temp_path = desktop
                .write_temp_drag_png(&png_bytes, &format!("clip-{}", id.0))
                .map_err(|err| err.to_string())?;
            NativeDragData::Files(vec![temp_path])
        }
        ClipKind::Text | ClipKind::RichText => NativeDragData::Text(item.full_text),
    };
    Ok((
        PreparedNativeDrag {
            data,
            badge,
            missing_file_count,
            used_thumb_fallback,
        },
        summary,
    ))
}

impl HistoryPanel {
    pub(super) fn pinned_clip_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| matches!(row, RowEntry::Clip(s) if s.is_top_pinned()))
            .count()
    }

    pub(super) fn launch_native_drag_for_clip(
        &mut self,
        id: ClipItemId,
        cx: &mut Context<'_, Self>,
    ) {
        self.row_icon_drag = None;
        self.pressed_clip_intent = None;
        (self.on_request)(PanelRequest::HoverPreview(None));
        let history = self.ports.query();
        let expected_epochs = history.live_epochs();
        if !history.authorize_clip_access(id, expected_epochs.0, expected_epochs.2) {
            self.item_cache.remove(&id);
            cx.notify();
            return;
        }
        let expected_summary = self.rows.iter().find_map(|row| match row {
            RowEntry::Clip(s) if s.id == id => Some((**s).clone()),
            _ => None,
        });
        let cached_item = self
            .item_cache
            .get(&id)
            .filter(|(it, _)| {
                expected_summary
                    .as_ref()
                    .is_none_or(|s| it.summary.same_persisted_state(s))
            })
            .map(|(it, _)| it.clone());
        let Some(guard) = NativeDragFlightGuard::try_acquire(&self.native_drag_in_flight) else {
            cx.notify();
            return;
        };

        let desktop = self.ports.desktop();
        let palette = self.palette.clone();
        self.drag_prepare_gen = self.drag_prepare_gen.wrapping_add(1);
        let prep_gen = self.drag_prepare_gen;

        self.drag_prepare_task = Some(cx.spawn(async move |weak, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    prepare_native_drag_payload_off_thread(
                        history.as_ref(),
                        desktop.as_ref(),
                        &palette,
                        id,
                        cached_item,
                    )
                })
                .await;

            let _ = weak.update(cx, |panel, cx| {
                if panel.drag_prepare_gen != prep_gen {
                    drop(guard);
                    return;
                }
                panel.drag_prepare_task = None;
                let live_history = panel.ports.query();
                if !crate::async_preview::epochs_and_clip_still_authorized(
                    &live_history,
                    id,
                    expected_epochs,
                ) {
                    panel.item_cache.remove(&id);
                    drop(guard);
                    return;
                }
                let prepared = match outcome {
                    Ok((prepared, summary)) => {
                        if let Some(ref exp) = expected_summary
                            && !summary.same_persisted_state(exp)
                        {
                            drop(guard);
                            return;
                        }
                        prepared
                    }
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            item_id = id.0,
                            "failed to prepare native drag-out payload"
                        );
                        panel.show_toast(
                            cbx_config::t!("toast.drag_prepare_failed", error = err).into_owned(),
                            cx,
                        );
                        drop(guard);
                        cx.notify();
                        return;
                    }
                };
                if prepared.missing_file_count > 0 {
                    panel.show_toast(
                        cbx_config::t!(
                            "toast.drag_skipped_missing_files",
                            count = prepared.missing_file_count
                        )
                        .into_owned(),
                        cx,
                    );
                } else if prepared.used_thumb_fallback {
                    panel.show_toast(
                        cbx_config::t!("toast.drag_image_thumb_fallback").into_owned(),
                        cx,
                    );
                }
                let drag_backend = panel.ports.desktop();
                let runtime_for_drag = panel.ports.clone();
                cx.notify();
                // Defer modal OS native drag execution to the top-level foreground executor tick
                // so it runs outside GPUI's `AppCell`/`Entity` mutable borrow stack.
                cx.foreground_executor()
                    .spawn(async move {
                        let _guard = guard;
                        if drag_backend
                            .start_native_drag_with_badge(&prepared.data, Some(&prepared.badge))
                            == NativeDragOutcome::Dropped
                        {
                            runtime_for_drag.paste().commit_clip_usage(id);
                            runtime_for_drag.paste().emit_paste_sound_cue_if_enabled();
                            if prepared.missing_file_count > 0 {
                                runtime_for_drag.shell().push_toast(
                                    cbx_config::t!(
                                        "toast.drag_skipped_missing_files",
                                        count = prepared.missing_file_count
                                    )
                                    .into_owned(),
                                );
                            }
                        }
                    })
                    .detach();
            });
        }));
    }

    pub(super) fn handle_row_icon_drag_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(mut drag) = self.row_icon_drag.clone() else {
            return;
        };
        if ev.pressed_button != Some(MouseButton::Left) {
            self.row_icon_drag = None;
            cx.notify();
            return;
        }
        let dx = f32::from(ev.position.x - drag.start_pos.x);
        let dy = f32::from(ev.position.y - drag.start_pos.y);
        if !drag.active {
            if dx.hypot(dy) < 5.0 {
                return;
            }
            drag.active = true;
            self.pressed_clip_intent = None;
            (self.on_request)(PanelRequest::HoverPreview(None));
        }

        let horizontal_pull_out = dx.abs() >= 36.0 && dx.abs() > dy.abs() * 1.35;
        let outside_panel = self.ports.desktop().is_cursor_over_main_window() == Some(false);
        if !drag.is_top_pinned || outside_panel || horizontal_pull_out {
            self.launch_native_drag_for_clip(drag.item_id, cx);
            return;
        }

        let pinned_count = self.pinned_clip_count();
        if pinned_count > 1 {
            let cfg = self.ports.config().snapshot_config();
            let stride = self.current_list_row_stride(&cfg).max(20.0);
            let delta_rows = (dy / stride).round() as isize;
            let base_pin_idx = self
                .rows
                .iter()
                .take(drag.source_row_index)
                .filter(|r| matches!(r, RowEntry::Clip(s) if s.is_top_pinned()))
                .count() as isize;
            let clamped = (base_pin_idx + delta_rows).clamp(0, (pinned_count - 1) as isize);
            drag.target_pinned_index = Some(clamped as usize);
        }
        self.row_icon_drag = Some(drag);
        cx.notify();
    }

    pub(super) fn handle_row_icon_drag_end(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(drag) = self.row_icon_drag.take() else {
            return;
        };
        if !drag.active {
            self.pressed_clip_intent = None;
            let _ = self.activate_captured_clip_intent(
                drag.intent,
                ev.modifiers.shift,
                None,
                false,
                cx,
            );
            return;
        }

        if drag.is_top_pinned
            && let Some(target_idx) = drag.target_pinned_index
            && self
                .ports
                .commands()
                .move_pinned_to(drag.item_id, target_idx)
                .is_ok()
        {
            self.item_cache.clear();
            self.refresh_items(cx);
            self.select_clip_by_id(drag.item_id, cx);
            return;
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use cbx_domain::{ClipSummary, SmartSubtype};

    use super::*;

    fn row_clip(id: i64) -> RowEntry {
        RowEntry::Clip(Box::new(ClipSummary {
            id: ClipItemId(id),
            content_hash: format!("h-{id}"),
            kind: ClipKind::Text,
            subtype: SmartSubtype::Plain,
            detected_lang: None,
            preview_text: format!("item-{id}"),
            alias: String::new(),
            ocr_text: String::new(),
            thumb_ref: None,
            source_app_name: None,
            is_favorite: false,
            pin_order: None,
            group_id: None,
            use_count: 1,
            byte_size: 6,
            meta_json: String::new(),
            created_at_ms: 0,
            updated_at_ms: 0,
            sync_uuid: String::new(),
            derived_text: None,
            has_native_formats: false,
            tags: Vec::new(),
            match_snippet: None,
        }))
    }

    #[test]
    fn resolve_paste_plain_mode_truth_table() {
        // Default off: Enter -> rich, Shift+Enter -> plain.
        assert!(!cbx_host::runtime::AppRuntime::resolve_paste_plain_mode(
            false, false
        ));
        assert!(cbx_host::runtime::AppRuntime::resolve_paste_plain_mode(
            false, true
        ));
        // Default on: Enter -> plain, Shift+Enter -> rich (inverted).
        assert!(cbx_host::runtime::AppRuntime::resolve_paste_plain_mode(
            true, false
        ));
        assert!(!cbx_host::runtime::AppRuntime::resolve_paste_plain_mode(
            true, true
        ));
    }

    #[test]
    fn clip_row_activation_requires_matching_pressed_and_released_item_id() {
        let a = ClipItemId(10);
        let b = ClipItemId(11);
        assert!(should_activate_pressed_clip(Some(a), a));
        assert!(!should_activate_pressed_clip(Some(a), b));
        assert!(!should_activate_pressed_clip(None, a));
    }

    #[test]
    fn multi_selection_toggle_range_and_merge_paste_order() {
        let rows = vec![row_clip(1), row_clip(2), row_clip(3), row_clip(4)];
        let mut sel = MultiSelection::new();
        assert!(sel.is_empty());
        assert!(!sel.has_selection());

        // Secondary-modifier click preserves selection order.
        sel.toggle(ClipItemId(3), 2);
        assert_eq!(sel.len(), 1);
        assert!(sel.has_selection());

        sel.toggle(ClipItemId(1), 0);
        assert_eq!(sel.len(), 2);
        assert!(sel.has_selection());
        assert_eq!(sel.ordered_ids(), &[ClipItemId(3), ClipItemId(1)]);

        // Toggling an existing ID removes it.
        sel.toggle(ClipItemId(3), 2);
        assert_eq!(sel.ordered_ids(), &[ClipItemId(1)]);
        assert!(sel.has_selection());

        // Shift+Arrow range selection from anchor 1 to 3 selects rows 1..=3.
        sel.clear();
        sel.select_range(&rows, 1, 3);
        assert_eq!(
            sel.ordered_ids(),
            &[ClipItemId(2), ClipItemId(3), ClipItemId(4)]
        );
        assert!(sel.has_selection());

        // Retaining against a filtered list drops vanished rows cleanly.
        let filtered = vec![row_clip(2), row_clip(4)];
        sel.retain_in_rows(&filtered);
        assert_eq!(sel.ordered_ids(), &[ClipItemId(2), ClipItemId(4)]);

        // Merge paste joins non-empty items cleanly by newline or space.
        let parts = vec!["alpha".to_owned(), String::new(), "beta".to_owned()];
        assert_eq!(merge_clip_texts(&parts, "\n"), "alpha\nbeta");
        assert_eq!(merge_clip_texts(&parts, " "), "alpha beta");
    }

    #[test]
    fn counterexample_select_all_unprotected_skips_pinned_and_favorited_while_manual_toggle_allows_them()
     {
        let mut fav = match row_clip(10) {
            RowEntry::Clip(c) => c,
            RowEntry::Vault(_) => unreachable!(),
        };
        fav.is_favorite = true;
        let mut top_pin = match row_clip(20) {
            RowEntry::Clip(c) => c,
            RowEntry::Vault(_) => unreachable!(),
        };
        top_pin.pin_order = Some(0);
        let rows = vec![
            RowEntry::Clip(top_pin),
            row_clip(21),
            RowEntry::Clip(fav),
            row_clip(22),
        ];

        assert_eq!(MultiSelection::count_unprotected_clips(&rows), 2);

        let mut sel = MultiSelection::new();
        assert_eq!(sel.toggle_all_unprotected(&rows), 2);
        assert!(sel.are_all_unprotected_selected(&rows));
        assert_eq!(sel.ordered_ids(), &[ClipItemId(21), ClipItemId(22)]);
        assert!(!sel.contains(ClipItemId(10)));
        assert!(!sel.contains(ClipItemId(20)));

        // Manual click on a favorited or top-pinned row is still permitted when explicitly chosen.
        sel.toggle(ClipItemId(10), 2);
        assert!(sel.contains(ClipItemId(10)));
        assert_eq!(sel.len(), 3);

        // Toggling `Select All` again when all unprotected clips are already checked clears all.
        assert_eq!(sel.toggle_all_unprotected(&rows), 0);
        assert!(sel.is_empty());
    }

    #[test]
    fn property_extend_click_range_preserves_uniqueness_and_spans_both_directions() {
        let rows: Vec<RowEntry> = (1..=8).map(row_clip).collect();
        for anchor in 0..rows.len() {
            for target in 0..rows.len() {
                let mut sel = MultiSelection::new();
                sel.toggle(ClipItemId((anchor + 1) as i64), anchor);
                sel.extend_click_range(&rows, None, target);
                let expected_len = anchor.abs_diff(target) + 1;
                assert_eq!(sel.len(), expected_len);
                assert_eq!(sel.ordered_ids().len(), expected_len);
                let (lo, hi) = if anchor <= target {
                    (anchor, target)
                } else {
                    (target, anchor)
                };
                for ix in lo..=hi {
                    assert!(sel.contains(ClipItemId((ix + 1) as i64)));
                }
            }
        }
    }

    #[test]
    fn native_drag_badge_maps_types_languages_and_active_theme_colors() {
        let dark = ThemePalette::from_theme_id(cbx_domain::ThemeId::ZedOneDark);
        let light = ThemePalette::from_theme_id(cbx_domain::ThemeId::MinimalLight);

        let cases = [
            (ClipKind::Image, SmartSubtype::Plain, None, "", "IMG"),
            (ClipKind::Files, SmartSubtype::Plain, None, "", "FIL"),
            (
                ClipKind::Text,
                SmartSubtype::Url,
                None,
                "https://example.com",
                "URL",
            ),
            (ClipKind::Text, SmartSubtype::Color, None, "#1E293B", "HEX"),
            (ClipKind::Text, SmartSubtype::Json, None, "{}", "JSN"),
            (
                ClipKind::Text,
                SmartSubtype::Code,
                Some("rust"),
                "fn main() {}",
                "RS",
            ),
            (
                ClipKind::Text,
                SmartSubtype::Code,
                Some("SQL"),
                "SELECT 1;",
                "SQL",
            ),
            (ClipKind::Text, SmartSubtype::Plain, None, "hello", "TXT"),
            (ClipKind::RichText, SmartSubtype::Plain, None, "rich", "RTF"),
        ];

        for (kind, subtype, lang, preview, expected_label) in cases {
            let dark_badge = build_native_drag_badge(kind, subtype, lang, preview, "", &dark);
            let light_badge = build_native_drag_badge(kind, subtype, lang, preview, "", &light);
            assert_eq!(dark_badge.label, expected_label);
            assert_eq!(light_badge.label, expected_label);
            assert!((2..=3).contains(&dark_badge.label.len()));
            assert!(
                dark_badge
                    .label
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '#')
            );
            assert_ne!(dark_badge.bg_rgb, dark_badge.fg_rgb);
            assert_ne!(light_badge.bg_rgb, light_badge.fg_rgb);
            if subtype != SmartSubtype::Color {
                assert_ne!(dark_badge.bg_rgb, light_badge.bg_rgb);
            } else {
                assert_eq!(dark_badge.bg_rgb, 0x1E293B);
                assert_eq!(dark_badge.fg_rgb, 0xFFFFFF);
            }
        }
    }

    #[test]
    fn draggable_file_path_filter_retains_unc_paths_without_blocking_disk_probe() {
        let filtered = filter_draggable_file_paths(vec![
            r"\\nas-offline\share\spec.pdf".to_owned(),
            r"C:\nonexistent_cbx_drag_test_998877\missing.pdf".to_owned(),
        ]);
        assert_eq!(
            filtered.existing,
            vec![PathBuf::from(r"\\nas-offline\share\spec.pdf")]
        );
        assert_eq!(filtered.missing_count, 1);
    }

    #[test]
    fn counterexample_draggable_file_filter_reports_partial_missing_local_files() {
        let tmp_dir =
            std::env::temp_dir().join(format!("cbx_drag_missing_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let present = tmp_dir.join("present.txt");
        let missing = tmp_dir.join("removed.txt");
        assert!(std::fs::write(&present, b"ok").is_ok());
        let _ = std::fs::remove_file(&missing);

        let filtered = filter_draggable_file_paths(vec![
            present.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
        ]);
        assert_eq!(filtered.existing, vec![present.clone()]);
        assert_eq!(filtered.missing_count, 1);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn property_draggable_file_filter_conserves_total_path_count() {
        let tmp_dir =
            std::env::temp_dir().join(format!("cbx_drag_prop_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp_dir);
        let real_a = tmp_dir.join("a.txt");
        let real_b = tmp_dir.join("b.txt");
        assert!(std::fs::write(&real_a, b"a").is_ok());
        assert!(std::fs::write(&real_b, b"b").is_ok());

        let pool = [
            real_a.to_string_lossy().into_owned(),
            real_b.to_string_lossy().into_owned(),
            tmp_dir.join("gone-1.txt").to_string_lossy().into_owned(),
            tmp_dir.join("gone-2.txt").to_string_lossy().into_owned(),
            r"\\server\share\remote.bin".to_owned(),
        ];

        for mask in 0..(1_usize << pool.len()) {
            let input: Vec<String> = pool
                .iter()
                .enumerate()
                .filter(|(i, _)| ((mask >> *i) & 1) == 1)
                .map(|(_, p)| p.clone())
                .collect();
            let total = input.len();
            let filtered = filter_draggable_file_paths(input);
            assert_eq!(filtered.existing.len() + filtered.missing_count, total);
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn counterexample_image_drag_resolution_falls_back_to_thumb_and_reports_unreadable_errors() {
        // 1. Primary blob readable: uses primary bytes without fallback flag.
        let ok_primary = resolve_image_drag_png_bytes(Some("primary"), Some("thumb"), |hash| {
            Ok(hash.as_bytes().to_vec())
        });
        assert_eq!(ok_primary, Ok((b"primary".to_vec(), false)));

        // 2. Primary blob unreadable while distinct thumb blob is readable: falls back explicitly.
        let fallback = resolve_image_drag_png_bytes(Some("primary"), Some("thumb"), |hash| {
            if hash == "primary" {
                Err("primary blob missing".to_owned())
            } else {
                Ok(b"thumb-png".to_vec())
            }
        });
        assert_eq!(fallback, Ok((b"thumb-png".to_vec(), true)));

        // 3. Both primary and thumb unreadable: returns structured Err instead of silent None.
        let both_failed = resolve_image_drag_png_bytes(Some("primary"), Some("thumb"), |hash| {
            Err(format!("{hash} missing"))
        });
        assert!(matches!(both_failed, Err(ref msg) if msg.contains("thumb missing")));

        // 4. Missing references altogether: returns explicit Err.
        let no_refs = resolve_image_drag_png_bytes(None, None, |_| unreachable!());
        assert!(no_refs.is_err());
    }
}
