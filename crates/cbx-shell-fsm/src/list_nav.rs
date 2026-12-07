//! Pure keyboard navigation and insertion-order-preserving multi-selection state for clip lists.
//!
//! Preserves the exact chronological order in which items were clicked or range-extended so
//! multi-item merge-paste operations join selected clips in user selection order.

use cbx_model::ClipItemId;

/// Deterministic list focus, range anchor, and order-preserving multi-selection state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ListSelectionState {
    focused_index: Option<usize>,
    focused_item_id: Option<ClipItemId>,
    anchor_index: Option<usize>,
    anchor_item_id: Option<ClipItemId>,
    selected_ids: Vec<ClipItemId>,
}

impl ListSelectionState {
    /// Creates an empty selection state with no focused index.
    pub const fn new() -> Self {
        Self {
            focused_index: None,
            focused_item_id: None,
            anchor_index: None,
            anchor_item_id: None,
            selected_ids: Vec::new(),
        }
    }

    /// Returns the currently focused row index, if any.
    pub const fn focused_index(&self) -> Option<usize> {
        self.focused_index
    }

    /// Returns the active range-selection anchor index, if any.
    pub const fn anchor_index(&self) -> Option<usize> {
        self.anchor_index
    }

    /// Returns the ordered slice of explicitly multi-selected clip IDs.
    pub fn selected_ids(&self) -> &[ClipItemId] {
        &self.selected_ids
    }

    /// Returns the number of explicitly multi-selected clip IDs.
    pub fn selected_len(&self) -> usize {
        self.selected_ids.len()
    }

    /// Reconciles focus, anchor, and multi-selection against a refreshed `item_ids` list:
    /// - Drops any `selected_ids` no longer present in `item_ids` while preserving order.
    /// - Follows the previously focused clip ID to its new position when still present,
    ///   or clamps the previous index safely inside bounds.
    /// - Resets focus and anchor to `None` when `item_ids` is empty.
    pub fn reconcile_items(&mut self, item_ids: &[ClipItemId]) {
        if item_ids.is_empty() {
            self.focused_index = None;
            self.focused_item_id = None;
            self.anchor_index = None;
            self.anchor_item_id = None;
            self.selected_ids.clear();
            return;
        }

        self.prune_missing_and_dedup_selected(item_ids);

        let max_idx = item_ids.len() - 1;
        let next_focus = if let Some(fid) = self.focused_item_id
            && let Some(pos) = item_ids.iter().position(|&id| id == fid)
        {
            pos
        } else if let Some(prev_idx) = self.focused_index {
            prev_idx.min(max_idx)
        } else {
            0
        };
        self.focused_index = Some(next_focus);
        self.focused_item_id = Some(item_ids[next_focus]);

        if let Some(aid) = self.anchor_item_id
            && let Some(apos) = item_ids.iter().position(|&id| id == aid)
        {
            self.anchor_index = Some(apos);
            self.anchor_item_id = Some(item_ids[apos]);
        } else if let Some(prev_anchor) = self.anchor_index {
            let clamped = prev_anchor.min(max_idx);
            self.anchor_index = Some(clamped);
            self.anchor_item_id = Some(item_ids[clamped]);
        } else {
            self.anchor_index = Some(next_focus);
            self.anchor_item_id = Some(item_ids[next_focus]);
        }
    }

    /// Resolves the [`ClipItemId`] at the currently focused index within `item_ids`.
    pub fn focused_id(&self, item_ids: &[ClipItemId]) -> Option<ClipItemId> {
        self.focused_index
            .and_then(|idx| item_ids.get(idx).copied())
    }

    /// Moves keyboard focus by `delta` rows, optionally extending a contiguous range selection
    /// from the active anchor while preserving prior selection order.
    pub fn move_by(&mut self, delta: isize, extend_selection: bool, item_ids: &[ClipItemId]) {
        if item_ids.is_empty() {
            self.reset_empty();
            return;
        }
        self.prune_missing_and_dedup_selected(item_ids);
        let max_idx = item_ids.len() - 1;

        let (base, target) = match self.focused_index {
            Some(cur) => {
                let clamped = cur.min(max_idx);
                let next = if delta >= 0 {
                    clamped.saturating_add(delta as usize).min(max_idx)
                } else {
                    clamped.saturating_sub(delta.unsigned_abs()).min(max_idx)
                };
                (clamped, next)
            }
            None => {
                let initial = if delta >= 0 { 0 } else { max_idx };
                (initial, initial)
            }
        };

        if extend_selection {
            let anchor = self.resolve_clamped_anchor(base, max_idx);
            self.set_focus_with_anchor(target, anchor, item_ids);
            self.apply_range_selection(anchor, target, item_ids);
        } else {
            self.clear_multi_selection();
            self.set_focus_with_anchor(target, target, item_ids);
        }
    }

    /// Moves keyboard focus to the first row (`0`), optionally extending range selection.
    pub fn move_home(&mut self, extend_selection: bool, item_ids: &[ClipItemId]) {
        if item_ids.is_empty() {
            self.reset_empty();
            return;
        }
        self.prune_missing_and_dedup_selected(item_ids);
        let max_idx = item_ids.len() - 1;
        let base = self.focused_index.map(|i| i.min(max_idx)).unwrap_or(0);

        if extend_selection {
            let anchor = self.resolve_clamped_anchor(base, max_idx);
            self.set_focus_with_anchor(0, anchor, item_ids);
            self.apply_range_selection(anchor, 0, item_ids);
        } else {
            self.clear_multi_selection();
            self.set_focus_with_anchor(0, 0, item_ids);
        }
    }

    /// Moves keyboard focus to the last row (`len - 1`), optionally extending range selection.
    pub fn move_end(&mut self, extend_selection: bool, item_ids: &[ClipItemId]) {
        if item_ids.is_empty() {
            self.reset_empty();
            return;
        }
        self.prune_missing_and_dedup_selected(item_ids);
        let max_idx = item_ids.len() - 1;
        let base = self.focused_index.map(|i| i.min(max_idx)).unwrap_or(0);
        let target = max_idx;

        if extend_selection {
            let anchor = self.resolve_clamped_anchor(base, max_idx);
            self.set_focus_with_anchor(target, anchor, item_ids);
            self.apply_range_selection(anchor, target, item_ids);
        } else {
            self.clear_multi_selection();
            self.set_focus_with_anchor(target, target, item_ids);
        }
    }

    /// Handles pointer row selection at `index` supporting single click, modifier toggle
    /// (`Ctrl`/`Cmd`+Click), and contiguous range extension (`Shift`+Click).
    pub fn click_row(
        &mut self,
        index: usize,
        toggle_multi: bool,
        extend_range: bool,
        item_ids: &[ClipItemId],
    ) {
        if item_ids.is_empty() {
            self.reset_empty();
            return;
        }
        self.prune_missing_and_dedup_selected(item_ids);
        let max_idx = item_ids.len() - 1;
        if index > max_idx {
            if let Some(cur) = self.focused_index
                && cur > max_idx
            {
                self.focused_index = Some(max_idx);
                self.focused_item_id = Some(item_ids[max_idx]);
            }
            if let Some(anc) = self.anchor_index
                && anc > max_idx
            {
                self.anchor_index = Some(max_idx);
                self.anchor_item_id = Some(item_ids[max_idx]);
            }
            return;
        }

        let clicked_id = item_ids[index];
        if extend_range {
            let base = self.focused_index.map(|i| i.min(max_idx)).unwrap_or(index);
            let anchor = self.resolve_clamped_anchor(base, max_idx);
            self.set_focus_with_anchor(index, anchor, item_ids);
            self.apply_range_selection(anchor, index, item_ids);
        } else if toggle_multi {
            if let Some(pos) = self.selected_ids.iter().position(|&id| id == clicked_id) {
                self.selected_ids.remove(pos);
            } else {
                self.selected_ids.push(clicked_id);
            }
            self.set_focus_with_anchor(index, index, item_ids);
        } else {
            self.clear_multi_selection();
            self.set_focus_with_anchor(index, index, item_ids);
        }
    }

    /// Selects every item in `item_ids`, preserving the first-selection order of any items
    /// already selected and appending remaining items in list order.
    pub fn select_all(&mut self, item_ids: &[ClipItemId]) {
        if item_ids.is_empty() {
            self.reset_empty();
            return;
        }
        self.prune_missing_and_dedup_selected(item_ids);
        for &id in item_ids {
            if !self.selected_ids.contains(&id) {
                self.selected_ids.push(id);
            }
        }
        let max_idx = item_ids.len() - 1;
        let focus = self.focused_index.map(|i| i.min(max_idx)).unwrap_or(0);
        self.focused_index = Some(focus);
        self.focused_item_id = Some(item_ids[focus]);
        self.anchor_index = Some(0);
        self.anchor_item_id = Some(item_ids[0]);
    }

    /// Clears explicit multi-selection while retaining the current single-row focus.
    pub fn clear_multi_selection(&mut self) {
        self.selected_ids.clear();
        self.anchor_index = self.focused_index;
        self.anchor_item_id = self.focused_item_id;
    }

    /// Returns `true` when `id` is currently part of the explicit multi-selection list.
    pub fn is_selected(&self, id: ClipItemId) -> bool {
        self.selected_ids.contains(&id)
    }

    /// Returns the effective ordered list of selected clip IDs for paste/export actions:
    /// - When `selected_ids` is non-empty, filters it in-order against `item_ids`.
    /// - Otherwise returns a single-element vector containing `focused_id(item_ids)` if present.
    pub fn ordered_selected_ids(&self, item_ids: &[ClipItemId]) -> Vec<ClipItemId> {
        if !self.selected_ids.is_empty() {
            self.selected_ids
                .iter()
                .copied()
                .filter(|id| item_ids.contains(id))
                .collect()
        } else if let Some(id) = self.focused_id(item_ids) {
            vec![id]
        } else {
            Vec::new()
        }
    }

    fn reset_empty(&mut self) {
        self.focused_index = None;
        self.focused_item_id = None;
        self.anchor_index = None;
        self.anchor_item_id = None;
        self.selected_ids.clear();
    }

    fn resolve_clamped_anchor(&self, fallback: usize, max_idx: usize) -> usize {
        self.anchor_index
            .map(|a| a.min(max_idx))
            .unwrap_or(fallback)
    }

    fn set_focus_with_anchor(&mut self, focus: usize, anchor: usize, item_ids: &[ClipItemId]) {
        self.focused_index = Some(focus);
        self.focused_item_id = item_ids.get(focus).copied();
        self.anchor_index = Some(anchor);
        self.anchor_item_id = item_ids.get(anchor).copied();
    }

    fn prune_missing_and_dedup_selected(&mut self, item_ids: &[ClipItemId]) {
        let mut unique = Vec::with_capacity(self.selected_ids.len());
        for &id in &self.selected_ids {
            if item_ids.contains(&id) && !unique.contains(&id) {
                unique.push(id);
            }
        }
        self.selected_ids = unique;
    }

    /// Updates `selected_ids` to cover the contiguous range from `anchor` toward `target`,
    /// keeping the existing relative order of items already selected within that range and
    /// appending newly covered items in the `anchor -> target` traversal direction.
    fn apply_range_selection(&mut self, anchor: usize, target: usize, item_ids: &[ClipItemId]) {
        let mut range_ids = Vec::new();
        if anchor <= target {
            for &id in &item_ids[anchor..=target] {
                if !range_ids.contains(&id) {
                    range_ids.push(id);
                }
            }
        } else {
            for idx in (target..=anchor).rev() {
                let id = item_ids[idx];
                if !range_ids.contains(&id) {
                    range_ids.push(id);
                }
            }
        }

        self.selected_ids.retain(|id| range_ids.contains(id));
        for id in range_ids {
            if !self.selected_ids.contains(&id) {
                self.selected_ids.push(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(raw: &[i64]) -> Vec<ClipItemId> {
        raw.iter().copied().map(ClipItemId).collect()
    }

    #[test]
    fn toggle_click_and_shift_range_preserve_first_selection_order() {
        let list = ids(&[10, 20, 30, 40, 50]);
        let mut nav = ListSelectionState::new();
        nav.reconcile_items(&list);
        assert_eq!(nav.focused_index(), Some(0));
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[10]));

        // Ctrl+Click items 40, then 20, then 50 -> exact click order [40, 20, 50].
        nav.click_row(3, true, false, &list);
        nav.click_row(1, true, false, &list);
        nav.click_row(4, true, false, &list);
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[40, 20, 50]));

        // Toggling 20 off leaves [40, 50] in order.
        nav.click_row(1, true, false, &list);
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[40, 50]));

        // Plain click on row 3 (40) clears multi-selection and focuses 40.
        nav.click_row(3, false, false, &list);
        assert!(nav.selected_ids().is_empty());
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[40]));

        // Shift+Up twice from row 3 -> [40, 30, 20] in chronological extension order.
        nav.move_by(-1, true, &list);
        nav.move_by(-1, true, &list);
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[40, 30, 20]));
    }

    #[test]
    fn reconcile_tracks_reordered_focus_id_clamps_deletions_and_handles_empty_lists() {
        let initial = ids(&[1, 2, 3, 4]);
        let mut nav = ListSelectionState::new();
        nav.reconcile_items(&initial);
        nav.click_row(2, true, false, &initial); // id 3
        nav.click_row(0, true, false, &initial); // id 1, focused on 1

        // Reorder list (move id 1 to index 2, drop id 3).
        let updated = ids(&[2, 4, 1]);
        nav.reconcile_items(&updated);
        assert_eq!(nav.focused_index(), Some(2));
        assert_eq!(nav.focused_id(&updated), Some(ClipItemId(1)));
        assert_eq!(nav.ordered_selected_ids(&updated), ids(&[1]));

        // Delete focused item (id 1) -> clamps index safely to last item (index 1, id 4).
        let shorter = ids(&[2, 4]);
        nav.reconcile_items(&shorter);
        assert_eq!(nav.focused_index(), Some(1));
        assert_eq!(nav.focused_id(&shorter), Some(ClipItemId(4)));

        // Empty list clears everything to None.
        nav.reconcile_items(&[]);
        assert_eq!(nav.focused_index(), None);
        assert_eq!(nav.anchor_index(), None);
        assert!(nav.selected_ids().is_empty());
        assert!(nav.ordered_selected_ids(&[]).is_empty());
    }

    #[test]
    fn home_end_and_select_all_stay_in_bounds() {
        let list = ids(&[100, 200, 300, 400]);
        let mut nav = ListSelectionState::new();
        nav.reconcile_items(&list);
        nav.move_end(false, &list);
        assert_eq!(nav.focused_index(), Some(3));
        nav.move_home(true, &list);
        assert_eq!(nav.focused_index(), Some(0));
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[400, 300, 200, 100]));

        nav.clear_multi_selection();
        nav.click_row(2, true, false, &list); // 300 selected first
        nav.select_all(&list);
        assert_eq!(nav.ordered_selected_ids(&list), ids(&[300, 100, 200, 400]));
    }
}
