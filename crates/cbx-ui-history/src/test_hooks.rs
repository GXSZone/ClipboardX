//! Headless GPUI test inspection and driving helpers for [`HistoryPanel`].

use cbx_domain::{ClipItemId, ClipSummary, FilterTab};
use gpui_kit::{App, Context, Window};

use super::{HistoryPanel, RowEntry};

impl HistoryPanel {
    pub fn test_visible_row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn test_first_screen_confirmed(&self) -> bool {
        self.first_screen_confirmed
    }

    pub fn test_active_tab(&self) -> FilterTab {
        self.active_tab
    }

    pub fn test_switch_filter_tab(&mut self, tab: FilterTab, cx: &mut Context<'_, Self>) {
        self.switch_filter_tab(tab, cx);
        self.run_single_flight_query_for_test(cx, true, None, false);
    }

    pub fn test_set_search_query(&mut self, query: &str, cx: &mut Context<'_, Self>) {
        self.search_query = query.to_owned();
        self.pending_search_query = None;
        self.search_debounce_task = None;
        self.run_single_flight_query_for_test(cx, true, None, false);
    }

    pub fn test_first_clip_id(&self) -> Option<ClipItemId> {
        self.rows.iter().find_map(|row| match row {
            RowEntry::Clip(summary) => Some(summary.id),
            RowEntry::Vault(_) => None,
        })
    }

    pub fn test_delete_clip_with_undo(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        self.delete_clip_with_undo(id, cx);
    }

    pub fn test_undo_last_delete(&mut self, cx: &mut Context<'_, Self>) {
        self.undo_last_delete(cx);
    }

    pub fn test_has_undo_banner(&self) -> bool {
        self.toast_banner.as_ref().is_some_and(|b| b.undoable)
    }

    pub fn test_selected_vault_is_some(&self) -> bool {
        self.selected_vault.is_some()
    }

    pub fn test_begin_content_edit(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.begin_content_edit(window, cx);
    }

    pub fn test_content_editor_value(&self, cx: &App) -> String {
        self.content_input.read(cx).value().to_string()
    }

    pub fn test_set_content_editor_value(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.content_input
            .update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
    }

    pub fn test_save_content_edit_in_place(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.save_content_edit(false, false, window, cx);
    }

    pub fn test_restore_original_content(
        &mut self,
        id: ClipItemId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.restore_original_content(id, window, cx);
    }

    pub fn test_select_all_visible_clips(&mut self, cx: &mut Context<'_, Self>) -> usize {
        self.multi_selection.clear();
        if self.is_slim || self.active_tab == FilterTab::Accounts {
            self.batch_manage_mode = false;
            cx.notify();
            return 0;
        }
        self.batch_manage_mode = true;
        for (idx, row) in self.rows.iter().enumerate() {
            if let RowEntry::Clip(summary) = row {
                self.multi_selection.toggle(summary.id, idx);
            }
        }
        cx.notify();
        self.multi_selection.len()
    }

    pub fn test_is_batch_manage_mode(&self) -> bool {
        self.is_dual_batch_mode()
    }

    pub fn test_visible_clip_count(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| matches!(r, RowEntry::Clip(_)))
            .count()
    }

    pub fn test_is_search_focused(&self, window: &Window, cx: &App) -> bool {
        self.is_search_focused(window, cx)
    }

    pub fn test_active_index(&self) -> Option<usize> {
        self.active_index
    }

    pub fn test_external_context_anchor_row(&self) -> Option<usize> {
        self.external_context_anchor_row
    }

    pub fn test_first_clip_summary(&self) -> Option<ClipSummary> {
        self.rows.iter().find_map(|r| match r {
            RowEntry::Clip(s) => Some((**s).clone()),
            RowEntry::Vault(_) => None,
        })
    }

    pub fn test_toast_message(&self) -> Option<String> {
        self.toast_banner.as_ref().map(|b| b.message.clone())
    }

    pub fn test_fetch_limit(&self) -> usize {
        self.fetch_limit
    }

    pub fn test_set_fetch_limit(&mut self, limit: usize, cx: &mut Context<'_, Self>) {
        self.fetch_limit = limit;
        self.run_single_flight_query_for_test(cx, false, None, false);
    }

    pub fn test_exit_batch_manage_mode(&mut self, cx: &mut Context<'_, Self>) {
        self.exit_batch_manage_mode(cx);
    }
}

#[cfg(test)]
mod regression_tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use cbx_domain::{ClipItemId, FilterTab};
    use cbx_shell_fsm::FocusTarget;
    use gpui_kit::{AppContext, Entity, VisualTestContext, px, size};

    use super::*;
    use crate::{ActiveOverlay, preview_text_fingerprint};
    use cbx_host::runtime::AppRuntime;
    use cbx_host::test_support::{IsolatedTestDir, ingest_text};
    use cbx_ui_core::test_support::acquire_headless_ui_test_lock;

    #[test]
    fn preview_text_fingerprint_is_content_addressed_not_pointer_addressed() {
        let a = String::from("identical preview text payload");
        let b = a.clone();
        assert_ne!(a.as_ptr(), b.as_ptr());
        assert_eq!(preview_text_fingerprint(&a), preview_text_fingerprint(&b));
        assert_ne!(
            preview_text_fingerprint(&a),
            preview_text_fingerprint("different preview text payload")
        );
        assert_eq!(ActiveOverlay::None.focus_target(), None);
        assert_eq!(
            ActiveOverlay::LanDrop.focus_target(),
            Some(FocusTarget::ModalEditor)
        );
        assert_eq!(
            ActiveOverlay::ToolboxPopover.focus_target(),
            Some(FocusTarget::ContextPopover)
        );
    }

    #[gpui_kit::test]
    fn counterexample_select_index_and_select_tab_clear_stale_inline_editors(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let _lock = acquire_headless_ui_test_lock();
        cx.update(gpui_kit::init);
        let dir = IsolatedTestDir::new("history_inline_editors");
        let root = dir.path();
        let paths = cbx_config::AppPaths::from_root_with_meta(
            root.clone(),
            root,
            cbx_config::DataDirSource::Portable,
        );
        let Ok(runtime) = AppRuntime::new_for_headless_ui_test_with_paths(paths) else {
            return;
        };
        ingest_text(&runtime, "first-clip", "Notes", 1_700_000_001_000);
        ingest_text(&runtime, "second-clip", "Editor", 1_700_000_002_000);

        let slot: Rc<RefCell<Option<Entity<HistoryPanel>>>> = Rc::new(RefCell::new(None));
        let capture = Rc::clone(&slot);
        let rt = runtime.clone();
        let handle = cx.open_window(size(px(760.0), px(520.0)), move |window, cx| {
            let panel = cx.new(|cx| {
                HistoryPanel::new(
                    cbx_client::Host::new(rt.clone()),
                    Rc::new(cbx_ui_core::image_registry::ImageRegistry::new(
                        rt.history(),
                        rt.desktop(),
                    )),
                    Rc::new(|_| {}),
                    window,
                    cx,
                )
            });
            *capture.borrow_mut() = Some(panel.clone());
            cbx_ui_primitives::BorderlessWindowRoot::new(panel, window, cx)
        });
        let mut vcx = VisualTestContext::from_window(handle.into(), cx);
        let Some(panel) = slot.borrow().clone() else {
            return;
        };

        vcx.update(|_window, cx| {
            panel.update(cx, |p, cx| {
                p.refresh_items(cx);
                p.group_editing_id = Some(ClipItemId(1));
                p.sync_focus_stack();
                assert_eq!(p.focus_stack.current(), FocusTarget::ModalEditor);
                p.select_index(1, cx);
                assert_eq!(
                    p.group_editing_id, None,
                    "selecting another row must close stale group_editing_id"
                );
                p.content_editing_id = Some(ClipItemId(2));
                p.switch_filter_tab(FilterTab::Text, cx);
                assert_eq!(
                    p.content_editing_id, None,
                    "switching tabs must close stale content_editing_id"
                );
                p.sync_focus_stack();
                assert_eq!(p.focus_stack.current(), FocusTarget::ClipList);
            });
        });
    }
}
