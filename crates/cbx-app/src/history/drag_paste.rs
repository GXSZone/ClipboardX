//! Order-preserving multi-selection state, row-icon drag pin reordering, and cross-application
//! OS-native drag-out (temporary PNG / file paths / text) for [`HistoryPanel`].

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use cbx_model::{ClipItemId, ClipKind};
use cbx_platform::{NativeDragData, write_temp_drag_png};
use gpui_kit::{Context, MouseButton, MouseMoveEvent, MouseUpEvent, Window};

use crate::history::preview::extract_file_paths_from_item;
use crate::runtime::AppRuntime;

use super::{HistoryPanel, NativeDragFlightGuard, PanelRequest, RowEntry};

/// Resolves whether a paste action strips rich formatting into plain text:
/// - Default (`plain_by_default = false`): `Enter` preserves rich formatting, `Shift+Enter` pastes plain text.
/// - Enabled (`plain_by_default = true`): `Enter` pastes plain text, `Shift+Enter` inverts back to rich formatting.
pub(crate) const fn resolve_paste_plain_mode(plain_by_default: bool, shift_held: bool) -> bool {
    AppRuntime::resolve_paste_plain_mode(plain_by_default, shift_held)
}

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

    /// Returns `true` when at least 2 clip items are selected and the bottom bulk bar should show.
    pub(crate) fn is_bar_active(&self) -> bool {
        self.ids.len() >= 2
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

/// Filters file paths for native drag-out, retaining remote UNC paths without synchronous
/// SMB `exists()` probes so dragging a network share entry never stalls the UI thread.
fn filter_draggable_file_paths(raw_paths: Vec<String>) -> Vec<PathBuf> {
    raw_paths
        .into_iter()
        .filter_map(|raw| {
            if cbx_model::is_network_unc_path(&raw) {
                Some(PathBuf::from(raw))
            } else {
                let p = PathBuf::from(raw);
                p.exists().then_some(p)
            }
        })
        .collect()
}

impl HistoryPanel {
    pub(super) fn pinned_clip_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|row| matches!(row, RowEntry::Clip(s) if s.is_top_pinned()))
            .count()
    }

    pub(super) fn build_native_drag_data(&self, id: ClipItemId) -> Option<NativeDragData> {
        let item = self.runtime.engine.load_cold_clip(id).ok()?;
        match item.summary.kind {
            ClipKind::Files => {
                let existing = filter_draggable_file_paths(extract_file_paths_from_item(&item));
                if existing.is_empty() {
                    Some(NativeDragData::Text(item.full_text))
                } else {
                    Some(NativeDragData::Files(existing))
                }
            }
            ClipKind::Image => {
                let hash = item
                    .blob_ref
                    .as_deref()
                    .or(item.summary.thumb_ref.as_deref())?;
                let png_bytes = self.runtime.engine.load_blob_png(hash).ok()?;
                let temp_path = write_temp_drag_png(&png_bytes, &format!("clip-{}", id.0)).ok()?;
                Some(NativeDragData::Files(vec![temp_path]))
            }
            ClipKind::Text | ClipKind::RichText => Some(NativeDragData::Text(item.full_text)),
        }
    }

    pub(super) fn launch_native_drag_for_clip(
        &mut self,
        id: ClipItemId,
        cx: &mut Context<'_, Self>,
    ) {
        self.row_icon_drag = None;
        self.pressed_clip_id = None;
        (self.on_request)(PanelRequest::HoverPreview(None));
        let Some(guard) = NativeDragFlightGuard::try_acquire(&self.native_drag_in_flight) else {
            cx.notify();
            return;
        };
        let Some(drag_data) = self.build_native_drag_data(id) else {
            drop(guard);
            cx.notify();
            return;
        };
        let drag_backend = Arc::clone(&self.runtime.platform.drag);
        cx.notify();
        // Defer modal OS native drag execution to the top-level foreground executor tick so it
        // runs outside GPUI's `AppCell`/`Entity` mutable borrow stack and prevents re-entrancy.
        cx.foreground_executor()
            .spawn(async move {
                let _guard = guard;
                let _ = drag_backend.start_native_drag(&drag_data);
            })
            .detach();
    }

    pub(super) fn handle_row_icon_drag_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(mut drag) = self.row_icon_drag else {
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
            self.pressed_clip_id = None;
            (self.on_request)(PanelRequest::HoverPreview(None));
        }

        let horizontal_pull_out = dx.abs() >= 36.0 && dx.abs() > dy.abs() * 1.35;
        let outside_panel = self
            .runtime
            .platform
            .window_focus
            .is_cursor_over_main_window()
            == Some(false);
        if !drag.is_top_pinned || outside_panel || horizontal_pull_out {
            self.launch_native_drag_for_clip(drag.item_id, cx);
            return;
        }

        let pinned_count = self.pinned_clip_count();
        if pinned_count > 1 {
            let cfg = self.runtime.snapshot_config();
            let stride = cfg.scaled_list_row_stride().max(24.0);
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
            self.activate_clip_by_id(drag.item_id, ev.modifiers.shift, cx);
            return;
        }

        if drag.is_top_pinned
            && let Some(target_idx) = drag.target_pinned_index
            && self
                .runtime
                .engine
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
    use cbx_model::{ClipRowMeta, SmartSubtype};

    use super::*;

    fn row_clip(id: i64) -> RowEntry {
        RowEntry::Clip(Box::new(ClipRowMeta {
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
            is_pinned: false,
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
        assert!(!resolve_paste_plain_mode(false, false));
        assert!(resolve_paste_plain_mode(false, true));
        // Default on: Enter -> plain, Shift+Enter -> rich (inverted).
        assert!(resolve_paste_plain_mode(true, false));
        assert!(!resolve_paste_plain_mode(true, true));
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
        assert!(!sel.is_bar_active());

        // Secondary-modifier click preserves selection order.
        sel.toggle(ClipItemId(3), 2);
        assert_eq!(sel.len(), 1);
        assert!(!sel.is_bar_active());

        sel.toggle(ClipItemId(1), 0);
        assert_eq!(sel.len(), 2);
        assert!(sel.is_bar_active());
        assert_eq!(sel.ordered_ids(), &[ClipItemId(3), ClipItemId(1)]);

        // Toggling an existing ID removes it.
        sel.toggle(ClipItemId(3), 2);
        assert_eq!(sel.ordered_ids(), &[ClipItemId(1)]);
        assert!(!sel.is_bar_active());

        // Shift+Arrow range selection from anchor 1 to 3 selects rows 1..=3.
        sel.clear();
        sel.select_range(&rows, 1, 3);
        assert_eq!(
            sel.ordered_ids(),
            &[ClipItemId(2), ClipItemId(3), ClipItemId(4)]
        );
        assert!(sel.is_bar_active());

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
    fn draggable_file_path_filter_retains_unc_paths_without_blocking_disk_probe() {
        let filtered = filter_draggable_file_paths(vec![
            r"\\nas-offline\share\spec.pdf".to_owned(),
            r"C:\nonexistent_cbx_drag_test_998877\missing.pdf".to_owned(),
        ]);
        assert_eq!(
            filtered,
            vec![PathBuf::from(r"\\nas-offline\share\spec.pdf")]
        );
    }
}
