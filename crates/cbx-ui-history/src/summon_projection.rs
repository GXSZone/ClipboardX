//! Non-blocking summon and first-paint projection loader for [`HistoryPanel`].
//!
//! Reads the lock-free, revocation-checked [`FirstScreenProjection`] and [`RenderSnapshot`]
//! without ever calling `sync_barrier()` or blocking on the single-writer engine thread, so
//! summoning, typing, and dismissing stay responsive even while the writer is busy for seconds.

use std::rc::Rc;

use cbx_domain::{FilterTab, ProjectionRevision};
use gpui_kit::{Context, px};

use crate::preview_cache::{
    filter_vault_rows_for_accounts_tab, filter_vault_rows_for_all_tab,
    resolve_anchored_active_index,
};
use crate::{HistoryPanel, PanelRequest, RowEntry};

impl HistoryPanel {
    /// Populates the panel immediately from wait-free, revocation-checked projections without
    /// blocking on the single-writer engine thread.
    ///
    /// - When a confirmed matching snapshot or confirmed first-screen projection exists, renders
    ///   real rows immediately (`first_screen_confirmed = true`).
    /// - When no trusted confirmed projection exists (for example right after privacy tightening
    ///   or dataset reload while the writer is busy), renders a safe input-ready empty state
    ///   (`first_screen_confirmed = false`) and enqueues an asynchronous filter refresh.
    pub fn apply_nonblocking_summon_projection(
        &mut self,
        cx: &mut Context<'_, Self>,
        reset_scroll: bool,
    ) {
        let prev_scroll = self.list_state.logical_scroll_top();
        let cfg = self.host.config().snapshot_config();
        let tab = self.active_tab;
        let query = self.search_query.clone();
        let group = self.active_group;

        self.pointer_hovered_index = None;
        self.cancel_all_async_cold_loads();

        let history = self.host.history();
        let live_epochs = history.live_epochs();
        let raw_snap = history.render_snapshot();
        let snap = history.sanitize_stale_snapshot(&raw_snap);
        let first = history.first_screen_projection();
        let is_default_first_screen =
            tab == FilterTab::All && group.is_none() && query.trim().is_empty();

        // Evict any cached preview entries that are no longer authorized under live epochs or
        // single-item suppression before rendering or warming previews.
        self.item_cache
            .retain(|id| history.authorize_clip_access(id, live_epochs.0, live_epochs.2));

        let snap_epochs_ok = snap.matches_dataset_and_privacy(live_epochs.0, live_epochs.2);
        let snap_vault_ok = snap.matches_vault_epoch(live_epochs.1);
        let first_epochs_ok =
            first.dataset_epoch == live_epochs.0 && first.privacy_epoch == live_epochs.2;

        let snap_matches = snap.confirmed
            && snap_epochs_ok
            && (tab != FilterTab::Accounts || snap_vault_ok)
            && snap.matches_query_filter(tab, group, &query);
        let snap_is_at_least_as_fresh = snap.dataset_epoch == first.dataset_epoch
            && snap.privacy_epoch == first.privacy_epoch
            && snap.projection_revision >= first.projection_revision;

        let mut combined = Vec::new();
        let mut need_async_filter = false;

        if snap_matches
            && (!is_default_first_screen
                || !first.confirmed
                || !first_epochs_ok
                || snap_is_at_least_as_fresh)
        {
            self.query_coordinator.note_projection_epochs(
                snap.dataset_epoch,
                snap.vault_epoch,
                snap.privacy_epoch,
                snap.projection_revision,
            );
            self.groups = snap.groups.to_vec();
            let vault_unlocked = snap.vault_unlocked && snap_vault_ok;
            self.vault_initialized = snap.vault_exists;
            self.vault_has_passphrase = snap.vault_has_passphrase;
            if !vault_unlocked {
                self.selected_vault = None;
                self.revealed_vault_secret = None;
                self.vault_ui.reveal_password = false;
                self.vault_ui.confirm_delete_id = None;
            }
            self.list_invalid_regex = snap.invalid_regex.as_deref().map(str::to_owned);
            self.list_query_error = snap.query_error.as_deref().map(str::to_owned);
            self.first_screen_confirmed = self.list_query_error.is_none();

            if self.list_query_error.is_some() {
                self.total_count = 0;
            } else if tab == FilterTab::Accounts {
                if vault_unlocked {
                    let filtered = filter_vault_rows_for_accounts_tab(
                        &snap.vault_rows,
                        self.vault_ui.active_category_tab,
                        &query,
                        200,
                    );
                    for entry in filtered {
                        if history.authorize_vault_access(entry.id, live_epochs.0, live_epochs.1) {
                            combined.push(RowEntry::Vault(entry));
                        }
                    }
                    self.total_count = combined.len() as u64;
                } else {
                    self.total_count = 0;
                }
            } else {
                if tab == FilterTab::All && vault_unlocked && !query.trim().is_empty() {
                    for entry in filter_vault_rows_for_all_tab(&snap.vault_rows, &query, 5) {
                        if history.authorize_vault_access(entry.id, live_epochs.0, live_epochs.1) {
                            combined.push(RowEntry::Vault(entry));
                        }
                    }
                } else if tab == FilterTab::All && !snap_vault_ok && !query.trim().is_empty() {
                    need_async_filter = true;
                }
                for clip in snap.clips.iter().take(self.fetch_limit) {
                    if history.authorize_clip_access(clip.id, live_epochs.0, live_epochs.2) {
                        combined.push(RowEntry::Clip(Box::new(clip.clone())));
                    }
                }
                self.total_count = snap.total_clip_count;
            }
            if snap.clips.len() < self.fetch_limit
                && (snap.clips.len() as u64) < snap.total_clip_count
            {
                need_async_filter = true;
            }
        } else if is_default_first_screen && first.confirmed && first_epochs_ok {
            // Instant bounded first-screen safe projection (`<= 40` rows, `<= 128 KiB`).
            self.query_coordinator.note_projection_epochs(
                first.dataset_epoch,
                first.vault_epoch,
                first.privacy_epoch,
                first.projection_revision,
            );
            self.groups = first.groups.to_vec();
            self.vault_initialized = first.vault_exists;
            self.vault_has_passphrase = first.vault_has_passphrase;
            if !first.vault_unlocked || first.vault_epoch != live_epochs.1 {
                self.selected_vault = None;
                self.revealed_vault_secret = None;
                self.vault_ui.reveal_password = false;
                self.vault_ui.confirm_delete_id = None;
            }
            self.list_invalid_regex = None;
            self.list_query_error = None;
            self.first_screen_confirmed = true;
            for clip in first.clips.iter().take(self.fetch_limit) {
                if history.authorize_clip_access(clip.id, live_epochs.0, live_epochs.2) {
                    combined.push(RowEntry::Clip(Box::new(clip.clone())));
                }
            }
            self.total_count = first.total_clip_count;
            need_async_filter = true;
        } else {
            // No trusted confirmed projection available: show safe input-ready empty state and
            // enqueue an asynchronous engine refresh without blocking the UI thread.
            let (ds, _vault, priv_ep) = live_epochs;
            self.query_coordinator.note_projection_epochs(
                ds,
                cbx_domain::VaultEpoch(0),
                priv_ep,
                ProjectionRevision(0),
            );
            self.groups = Vec::new();
            self.vault_initialized = snap.vault_exists || first.vault_exists;
            self.vault_has_passphrase = snap.vault_has_passphrase || first.vault_has_passphrase;
            self.selected_vault = None;
            self.revealed_vault_secret = None;
            self.vault_ui.reveal_password = false;
            self.vault_ui.confirm_delete_id = None;
            self.list_invalid_regex = None;
            self.list_query_error = None;
            self.total_count = 0;
            self.first_screen_confirmed = false;
            need_async_filter = true;
        }

        if need_async_filter {
            self.schedule_single_flight_query(cx, reset_scroll, None, false);
        }

        self.rows = Rc::from(combined);
        self.multi_selection.retain_in_rows(&self.rows);
        let row_stride = self.current_list_row_stride(&cfg);
        self.list_state
            .reset_with_uniform_height(self.rows.len(), px(row_stride));
        if !reset_scroll
            && !self.rows.is_empty()
            && (prev_scroll.item_ix > 0 || f32::from(prev_scroll.offset_in_item) > 0.5)
        {
            let mut clamped_scroll = prev_scroll;
            clamped_scroll.item_ix = clamped_scroll.item_ix.min(self.rows.len() - 1);
            self.list_state.scroll_to(clamped_scroll);
        }

        if self.rows.is_empty() {
            self.active_index = None;
            self.pointer_hovered_index = None;
            self.replace_selected_item(None);
            self.prepared_preview = None;
            self.selected_vault = None;
            self.revealed_vault_secret = None;
            self.vault_ui.reveal_password = false;
            if self.cached_image_full_res {
                for img in self.images.drain_full_image_cache() {
                    self.images.enqueue_evicted_gpu_image(img);
                }
            }
            self.replace_cached_image(None, false);
            self.image_viewport.reset();
            if self.is_slim {
                (self.on_request)(PanelRequest::HoverPreview(None));
            }
        } else {
            self.active_index = resolve_anchored_active_index(&self.rows, self.active_index, None);
            self.warm_visible_thumbnails(0, cx);
            self.populate_summon_preview_nonblocking(cx);
        }
        cx.notify();
    }

    /// Populates the right-pane preview for the active row without blocking on SQLite: reuses
    /// warm in-memory caches immediately or renders a lightweight summary preview while hydrating
    /// full cold text and image handles asynchronously off the UI thread.
    fn populate_summon_preview_nonblocking(&mut self, cx: &mut Context<'_, Self>) {
        if self.is_slim {
            return;
        }
        self.load_preview_entry(cx);
    }
}
