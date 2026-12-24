//! Snapshot list synchronization, vault category filtering, thumbnail warming,
//! two-tier standby cache reclamation, hover-preview resolution, active entry loading,
//! and transient feedback for [`HistoryPanel`].

use std::rc::Rc;
use std::time::{Duration, Instant};

#[cfg(any(test, feature = "test-support"))]
use cbx_domain::GroupId;
use cbx_domain::ViewFilterState;
use cbx_domain::{ClipItem, ClipItemId, ClipKind, FilterTab, SmartSubtype};
use cbx_ui_primitives::sync_readonly_textarea;
use gpui_kit::{Context, ListOffset, Window, px};

use crate::preview::PreparedPreview;
use crate::undo::UNDO_TTL;
use cbx_runtime::image_registry::{
    CachedGpuImage, FULL_GPU_MAX_EDGE, ImagePreviewLoadTier, THUMB_GPU_MAX_EDGE,
    resolve_image_preview_load_tier,
};
use cbx_ui_core::platform_bridge::supports_trusted_vault_keyring;

pub(crate) use super::preview_cache::{
    MAX_SINGLE_CACHED_ITEM_BYTES, compute_centered_scroll_top_index,
    compute_timeline_jump_fetch_limit, filter_vault_rows_for_accounts_tab,
    filter_vault_rows_for_all_tab, is_timeline_jump_within_fetch_ceiling, load_data_uri_image,
    resolve_anchored_active_index, resolve_timeline_jump_target,
};
use super::{
    HistoryPanel, HoverPreviewContent, HoverPreviewRequest, HoverPreviewTarget,
    INITIAL_FETCH_LIMIT, MAX_FETCH_LIMIT, PanelRequest, RowEntry, SLIM_LIST_TOP_LOGICAL_Y,
    ToastBanner, WARM_THUMB_BATCH,
};

impl HistoryPanel {
    /// Shows a standard transient toast message (`2.8s`).
    pub(super) fn show_toast(&mut self, msg: String, cx: &mut Context<'_, Self>) {
        let now = Instant::now();
        self.toast_banner = Some(ToastBanner {
            message: msg,
            shown_at: now,
            undoable: false,
        });
        self.toast_clear_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(2850))
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.toast_banner.as_ref().is_some_and(|b| {
                    !b.undoable && b.shown_at.elapsed() >= Duration::from_millis(2750)
                }) {
                    panel.toast_banner = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Shows a compact deletion Undo capsule (`4.0s` visual display while `Ctrl+Z` remains valid for `UNDO_TTL = 30s`).
    pub(super) fn show_undo_toast(&mut self, msg: String, cx: &mut Context<'_, Self>) {
        let now = Instant::now();
        self.toast_banner = Some(ToastBanner {
            message: msg,
            shown_at: now,
            undoable: true,
        });
        self.toast_clear_task = Some(cx.spawn(async move |weak, cx| {
            let visual_ttl = Duration::from_millis(4000);
            cx.background_executor().timer(visual_ttl).await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.toast_banner.as_ref().is_some_and(|b| {
                    b.undoable && b.shown_at.elapsed() >= Duration::from_millis(3900)
                }) {
                    panel.toast_banner = None;
                    cx.notify();
                }
            });
            cx.background_executor()
                .timer(UNDO_TTL.saturating_sub(visual_ttl))
                .await;
            let _ = weak.update(cx, |panel, _| {
                panel.undo_stack.prune_expired_at(Instant::now());
            });
        }));
        cx.notify();
    }

    /// Pulls any queued transient Toast notification from `AppRuntime` and schedules auto-dismissal.
    pub fn sync_pending_toast(&mut self, cx: &mut Context<'_, Self>) {
        let Some(msg) = self.runtime.shell().take_pending_toast() else {
            return;
        };
        self.show_toast(msg, cx);
    }

    /// Reloads visible rows from `CoreEngineActor` snapshots without moving the scroll viewport.
    pub fn refresh_items(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_items_with_scroll(cx, false);
    }

    /// Resets the history list back to the top item (`index 0`, `INITIAL_FETCH_LIMIT`) when the
    /// panel is summoned from hidden or mini-capsule standby state.
    ///
    /// Preserves the user's current selection and scroll offset when batch multi-select mode or an
    /// inline editing form is open (refreshing in place only when `snapshot_dirty` is true). Active
    /// search queries stay intact while still resetting scroll and selection to the top match.
    pub fn reset_to_top_on_summon(&mut self, snapshot_dirty: bool, cx: &mut Context<'_, Self>) {
        if !should_reset_history_on_summon(self.is_dual_batch_mode(), self.is_editing_inline_form())
        {
            if snapshot_dirty {
                self.refresh_items(cx);
            }
            return;
        }
        self.fetch_limit = INITIAL_FETCH_LIMIT;
        self.active_index = None;
        self.pointer_hovered_index = None;
        self.multi_selection.clear();
        (self.on_request)(PanelRequest::HoverPreview(None));
        self.arm_hover_selection_deadzone(Instant::now());
        self.refresh_items_with_scroll(cx, true);
    }

    pub(super) fn refresh_items_with_scroll(
        &mut self,
        cx: &mut Context<'_, Self>,
        reset_scroll: bool,
    ) {
        let anchor = (!reset_scroll)
            .then(|| {
                self.active_index
                    .and_then(|idx| self.rows.get(idx))
                    .and_then(|row| match row {
                        RowEntry::Clip(summary) => Some(summary.id),
                        RowEntry::Vault(_) => None,
                    })
            })
            .flatten();
        self.refresh_rows(cx, reset_scroll, anchor);
    }

    fn refresh_rows(
        &mut self,
        cx: &mut Context<'_, Self>,
        reset_scroll: bool,
        anchor: Option<ClipItemId>,
    ) {
        let prev_scroll = self.list_state.logical_scroll_top();
        let cfg = self.runtime.config().snapshot_config();
        let tab = self.active_tab;
        let query = self.search_query.clone();
        let group = self.active_group;

        self.pointer_hovered_index = None;

        let pre_snap = self.runtime.history().render_snapshot();
        if tab == FilterTab::Accounts
            && supports_trusted_vault_keyring()
            && !pre_snap.vault_unlocked
        {
            let _ = self.runtime.vault().try_unlock_vault_trusted_session();
        }

        if !query.trim().is_empty() || self.fetch_limit > 200 {
            self.runtime.shell().expand_hot_index_if_needed();
        }

        let filter_result = self.runtime.history().set_filter(ViewFilterState {
            active_tab: tab,
            active_group_id: group,
            search_query: query.clone(),
            active_app: self.runtime.capture().last_foreground_app_name(),
            limit: self.fetch_limit,
        });
        // Zero-I/O FIFO barrier ensuring the snapshot read below deterministically reflects any
        // preceding `SetFilter` or `LockVault` command without scanning CAS thumbnails on disk.
        let barrier_result = self.runtime.history().sync_barrier();

        let snap = self.runtime.history().render_snapshot();
        self.groups = snap.groups.to_vec();
        let vault_unlocked = snap.vault_unlocked;
        self.vault_initialized = snap.vault_exists;
        self.vault_has_passphrase = snap.vault_has_passphrase;
        if !vault_unlocked {
            self.revealed_vault_secret = None;
            self.vault_ui.reveal_password = false;
        }

        let snapshot_matches = snap.matches_query_filter(tab, group, &query);
        self.list_invalid_regex = if snapshot_matches {
            snap.invalid_regex.as_deref().map(str::to_owned)
        } else {
            None
        };
        self.list_query_error = if let Some(err) = snap.query_error.as_deref()
            && snapshot_matches
        {
            Some(err.to_owned())
        } else if let Err(err) = filter_result.or(barrier_result) {
            tracing::warn!(error = %err, "refresh_items filter query failed");
            Some(err.to_string())
        } else if !snapshot_matches {
            Some("snapshot filter mismatch".to_owned())
        } else {
            None
        };

        let mut combined = Vec::new();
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
                self.total_count = filtered.len() as u64;
                for entry in filtered {
                    combined.push(RowEntry::Vault(entry));
                }
            } else {
                self.total_count = 0;
            }
        } else {
            if tab == FilterTab::All && vault_unlocked && !query.trim().is_empty() {
                for entry in filter_vault_rows_for_all_tab(&snap.vault_rows, &query, 5) {
                    combined.push(RowEntry::Vault(entry));
                }
            }
            for clip in snap.clips.iter() {
                combined.push(RowEntry::Clip(Box::new(clip.clone())));
            }
            self.total_count = snap.total_clip_count;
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
                for img in self.runtime.drain_full_image_cache() {
                    self.runtime.enqueue_evicted_gpu_image(img);
                }
            }
            self.replace_cached_image(None, false);
            self.image_viewport.reset();
            if self.is_slim {
                (self.on_request)(PanelRequest::HoverPreview(None));
            }
        } else {
            self.active_index =
                resolve_anchored_active_index(&self.rows, self.active_index, anchor);
            let start = if reset_scroll {
                self.active_index.unwrap_or(0)
            } else {
                0
            };
            self.warm_visible_thumbnails(start);
            self.load_preview_entry();
        }
        cx.notify();
    }

    pub(super) fn maybe_load_more(&mut self, cx: &mut Context<'_, Self>) -> bool {
        if self.active_tab != FilterTab::Accounts
            && self.rows.len() >= self.fetch_limit
            && (self.rows.len() as u64) < self.total_count
            && self.fetch_limit < MAX_FETCH_LIMIT
        {
            self.fetch_limit = (self.fetch_limit + INITIAL_FETCH_LIMIT).min(MAX_FETCH_LIMIT);
            self.refresh_items_with_scroll(cx, false);
            true
        } else {
            false
        }
    }

    pub(super) fn switch_filter_tab(&mut self, tab: FilterTab, cx: &mut Context<'_, Self>) {
        if self.active_tab == tab {
            let needs_shrink = self.fetch_limit > INITIAL_FETCH_LIMIT;
            if needs_shrink {
                self.fetch_limit = INITIAL_FETCH_LIMIT;
                self.active_index = None;
                self.refresh_items_with_scroll(cx, true);
            } else {
                self.scroll_list_to_top(cx);
                let first_idx = (!self.rows.is_empty()).then_some(0);
                if self.active_index != first_idx {
                    self.active_index = first_idx;
                    if !self.is_slim {
                        self.load_preview_entry();
                    }
                    cx.notify();
                }
            }
            return;
        }
        self.search_debounce_task = None;
        let live_text = self.search_input.read(cx).value().to_string();
        self.search_query = self.pending_search_query.take().unwrap_or(live_text);
        self.active_tab = tab;
        self.retarget_tab_spring(tab);
        self.fetch_limit = INITIAL_FETCH_LIMIT;
        self.vault_ui.editor_open = false;
        self.vault_ui.reveal_password = false;
        self.vault_ui.confirm_delete_id = None;
        self.revealed_vault_secret = None;
        self.close_inline_editors();
        self.close_all_modals_and_popovers();
        if tab == FilterTab::Accounts {
            self.batch_manage_mode = false;
        }
        self.active_index = None;
        self.pointer_hovered_index = None;
        self.multi_selection.clear();
        (self.on_request)(PanelRequest::HoverPreview(None));
        self.refresh_items_with_scroll(cx, true);
    }

    /// Loads image thumbnails into the shared runtime cache and precomputes the first visible
    /// `PreparedPreview` entries starting at `start` so rapid pointer sweeps hit in-memory cache.
    fn warm_visible_thumbnails(&mut self, start: usize) {
        let mut loaded_thumbs = 0usize;
        let mut loaded_previews = 0usize;
        for row in self.rows.get(start..).unwrap_or_default() {
            if loaded_thumbs >= WARM_THUMB_BATCH && loaded_previews >= 2 {
                break;
            }
            let RowEntry::Clip(summary) = row else {
                continue;
            };
            if summary.kind == ClipKind::Image && loaded_thumbs < WARM_THUMB_BATCH {
                loaded_thumbs += 1;
                let _ = self.runtime.warm_image_thumb_from_row(summary);
            }
            if loaded_previews < 2 && summary.byte_size <= MAX_SINGLE_CACHED_ITEM_BYTES as u64 {
                loaded_previews += 1;
                let valid_cached = self
                    .item_cache
                    .get(&summary.id)
                    .is_some_and(|(it, _)| it.summary.same_persisted_state(summary));
                if !valid_cached && let Ok(item) = self.runtime.history().load_cold_clip(summary.id)
                {
                    let prep = PreparedPreview::from_item(&item);
                    self.item_cache.insert(summary.id, (item, prep));
                }
            }
        }
    }

    /// Replaces the currently bound preview image handle, enqueueing any replaced GPU image for
    /// immediate atlas eviction on the next UI render pass.
    pub(super) fn replace_cached_image(
        &mut self,
        next: Option<(ClipItemId, CachedGpuImage)>,
        full_res: bool,
    ) {
        let same_ptr = match (&self.cached_image, &next) {
            (Some((_, old_img)), Some((_, new_img))) => old_img.ptr_eq(new_img),
            _ => false,
        };
        if let Some((_, old_img)) = self.cached_image.take()
            && !same_ptr
        {
            self.runtime.enqueue_evicted_gpu_image(old_img);
        }
        self.cached_image = next;
        self.cached_image_full_res = full_res && self.cached_image.is_some();
    }

    fn replace_selected_item(&mut self, next: Option<ClipItem>) {
        let dropped_large = self
            .selected_item
            .as_ref()
            .is_some_and(|it| it.full_text.len() >= MAX_SINGLE_CACHED_ITEM_BYTES)
            && self.selected_item.as_ref().map(|it| it.summary.id)
                != next.as_ref().map(|it| it.summary.id);
        self.selected_item = next;
        if dropped_large {
            self.runtime.platform.system.trim_allocator_caches();
        }
    }

    /// Releases the currently displayed full-resolution preview image handle, clears multi-selection,
    /// and zeroizes any revealed vault password when hiding the panel or collapsing to the mini-capsule.
    pub fn release_full_preview_image(&mut self) -> Option<CachedGpuImage> {
        let _ = self.stop_lan_drop_server();
        self.batch_manage_mode = false;
        self.batch_group_modal_open = false;
        self.scoped_clear_ids = None;
        self.multi_selection.clear();
        self.revealed_vault_secret = None;
        self.vault_ui.reveal_password = false;
        self.cached_image_full_res = false;
        self.cached_image.take().map(|(_, img)| img)
    }

    /// Light standby (`10s`) reclamation: drops `item_cache` parsed previews, active preview
    /// state, full-resolution preview image, revealed secrets, and text buffers while preserving
    /// lightweight list thumbnails for instant re-open within the `10s..60s` window.
    pub fn reclaim_light_idle_caches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<CachedGpuImage> {
        self.item_cache.clear();
        self.item_cache.shrink_to_fit();
        self.fetch_limit = INITIAL_FETCH_LIMIT;
        self.prepared_preview = None;
        self.replace_selected_item(None);
        self.selected_vault = None;
        self.revealed_vault_secret = None;
        self.vault_ui.reveal_password = false;
        self.row_icon_drag = None;
        self.revealed_sensitive_id = None;
        self.color_picker = None;
        let _ = self.stop_lan_drop_server();
        self.batch_manage_mode = false;
        self.batch_group_modal_open = false;
        self.scoped_clear_ids = None;
        self.multi_selection.clear();
        self.undo_stack.prune_expired_at(Instant::now());
        self.last_synced_preview_sig = None;
        sync_readonly_textarea(&self.preview_textarea, "", window, cx);
        if self.content_editing_id.is_none() {
            sync_readonly_textarea(&self.content_input, "", window, cx);
        }
        self.cached_image_full_res = false;
        self.cached_image.take().map(|(_, img)| img)
    }

    /// Deep standby (`60s`) reclamation: runs light cleanup and also releases any retained
    /// preview handle so the shell can drop its GPU sprite atlas texture explicitly.
    pub fn reclaim_deep_idle_caches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<CachedGpuImage> {
        let light_img = self.reclaim_light_idle_caches(window, cx);
        self.cached_image.take().map(|(_, img)| img).or(light_img)
    }

    fn active_preview_index(&self) -> Option<usize> {
        self.active_index
    }

    /// Computes the logical vertical top coordinate of list row `ix` inside the visual shell.
    pub(crate) fn row_visual_top_y(&self, ix: usize) -> f32 {
        let cfg = self.runtime.config().snapshot_config();
        let ui_scale = cfg.ui_scale_factor();
        let top_y = (SLIM_LIST_TOP_LOGICAL_Y * ui_scale).round();
        let stride = self.current_list_row_stride(&cfg);
        let top = self.list_state.logical_scroll_top();
        let delta_rows = (ix as isize - top.item_ix as isize) as f32;
        let rel_y = delta_rows * stride - f32::from(top.offset_in_item);
        (top_y + rel_y).clamp(top_y, (cfg.effective_window_height() - 48.0).max(top_y))
    }

    /// Computes the logical vertical center coordinate of list row `ix` inside the visual shell.
    pub(crate) fn row_visual_center_y(&self, ix: usize) -> f32 {
        let cfg = self.runtime.config().snapshot_config();
        let ui_scale = cfg.ui_scale_factor();
        let row_top = self.row_visual_top_y(ix);
        let half = self.current_list_row_stride(&cfg) * 0.5;
        (row_top + half).clamp(
            (SLIM_LIST_TOP_LOGICAL_Y * ui_scale).round() + half * 0.5,
            cfg.effective_window_height() - 33.0,
        )
    }

    pub(crate) fn hover_preview_request_for_index(
        &self,
        ix: usize,
        immediate: bool,
    ) -> Option<HoverPreviewRequest> {
        let target = match self.rows.get(ix)? {
            RowEntry::Clip(summary) => HoverPreviewTarget::Clip(summary.id),
            RowEntry::Vault(entry) => HoverPreviewTarget::Vault(entry.id),
        };
        Some(HoverPreviewRequest {
            row_index: ix,
            target,
            row_visual_center_y: self.row_visual_center_y(ix),
            immediate,
        })
    }

    /// Resolves full preview data for the external slim-mode hover popup, reusing `item_cache`
    /// and warmed GPU thumbnail handles while keeping vault rows strictly password-free.
    pub fn resolve_hover_preview_content(
        &mut self,
        target: HoverPreviewTarget,
    ) -> Option<HoverPreviewContent> {
        match target {
            HoverPreviewTarget::Clip(id) => {
                let summary_hint = self.rows.iter().find_map(|r| match r {
                    RowEntry::Clip(s) if s.id == id => Some(s),
                    _ => None,
                });
                let (item, prepared) = if let Some((it, prep)) =
                    self.item_cache.get(&id).filter(|(it, _)| {
                        summary_hint.is_none_or(|s| it.summary.same_persisted_state(s))
                    }) {
                    (it.clone(), prep.clone())
                } else {
                    let fetched = self.runtime.history().load_cold_clip(id).ok()?;
                    let prep = PreparedPreview::from_item(&fetched);
                    self.item_cache.insert(id, (fetched.clone(), prep.clone()));
                    (fetched, prep)
                };

                let (image, image_orig_dims) = if item.summary.kind == ClipKind::Image {
                    if let Some(cached) = self.runtime.warm_image_thumb_from_item(&item) {
                        (Some(cached.image), (cached.orig_w, cached.orig_h))
                    } else {
                        (
                            None,
                            (prepared.image_dims.0 as u32, prepared.image_dims.1 as u32),
                        )
                    }
                } else if item.summary.subtype == SmartSubtype::Base64 {
                    (
                        load_data_uri_image(item.full_text.trim(), THUMB_GPU_MAX_EDGE),
                        (0, 0),
                    )
                } else {
                    (None, (0, 0))
                };

                Some(HoverPreviewContent::Clip {
                    item: Rc::new(item),
                    prepared: Rc::new(prepared),
                    image,
                    image_orig_dims,
                })
            }
            HoverPreviewTarget::Vault(vid) => self.rows.iter().find_map(|r| match r {
                RowEntry::Vault(entry) if entry.id == vid => {
                    Some(HoverPreviewContent::Vault(Rc::new(entry.clone())))
                }
                _ => None,
            }),
        }
    }

    pub(super) fn load_preview_entry(&mut self) {
        let target = self
            .active_preview_index()
            .and_then(|idx| self.rows.get(idx));
        match target {
            Some(RowEntry::Clip(summary)) => {
                self.selected_vault = None;
                self.revealed_vault_secret = None;
                self.vault_ui.reveal_password = false;
                self.vault_ui.confirm_delete_id = None;
                let id = summary.id;
                if self.revealed_sensitive_id != Some(id) {
                    self.revealed_sensitive_id = None;
                }
                let tier =
                    resolve_image_preview_load_tier(self.is_slim, self.image_viewport.actual_size);
                let want_full = tier == ImagePreviewLoadTier::FullResolutionOnDemand;
                let image_ready = !self.clip_shows_image_canvas(id, summary.kind)
                    || (self
                        .cached_image
                        .as_ref()
                        .is_some_and(|(cached_id, _)| *cached_id == id)
                        && self.cached_image_full_res == want_full);
                if self
                    .selected_item
                    .as_ref()
                    .is_some_and(|it| it.summary.same_persisted_state(summary))
                    && self
                        .prepared_preview
                        .as_ref()
                        .is_some_and(|p| p.item_id == id)
                    && image_ready
                {
                    let viewport_key = self
                        .prepared_preview
                        .as_ref()
                        .and_then(|p| p.file_image.as_ref())
                        .map(cbx_platform_shared::PreviewableImageFile::viewport_key);
                    let _ = self.image_viewport.sync_for_clip(
                        id,
                        viewport_key.as_deref().unwrap_or(&summary.content_hash),
                    );
                    return;
                }
                let resolved = if let Some((it, prep)) = self
                    .item_cache
                    .get(&id)
                    .filter(|(it, _)| it.summary.same_persisted_state(summary))
                {
                    Some((it.clone(), prep.clone()))
                } else {
                    self.runtime.history().load_cold_clip(id).ok().map(|item| {
                        let prep = PreparedPreview::from_item(&item);
                        self.item_cache.insert(id, (item.clone(), prep.clone()));
                        (item, prep)
                    })
                };
                match resolved {
                    Some((item, mut prep)) => {
                        let viewport_key = prep
                            .file_image
                            .as_ref()
                            .map(cbx_platform_shared::PreviewableImageFile::viewport_key);
                        let _ = self.image_viewport.sync_for_clip(
                            id,
                            viewport_key
                                .as_deref()
                                .unwrap_or(&item.summary.content_hash),
                        );
                        let tier = resolve_image_preview_load_tier(
                            self.is_slim,
                            self.image_viewport.actual_size,
                        );
                        let want_full = tier == ImagePreviewLoadTier::FullResolutionOnDemand;
                        let shows_canvas =
                            item.summary.kind == ClipKind::Image || prep.file_image.is_some();
                        let same_cached = self
                            .cached_image
                            .as_ref()
                            .is_some_and(|(cached_id, _)| *cached_id == id)
                            && (!shows_canvas || self.cached_image_full_res == want_full);
                        if !same_cached {
                            if !want_full && self.cached_image_full_res {
                                for img in self.runtime.drain_full_image_cache() {
                                    self.runtime.enqueue_evicted_gpu_image(img);
                                }
                            }
                            let (next_img, next_full) = if item.summary.kind == ClipKind::Image {
                                let loaded = match tier {
                                    ImagePreviewLoadTier::ThumbnailCacheOnly => {
                                        self.runtime.warm_image_thumb_from_item(&item)
                                    }
                                    ImagePreviewLoadTier::FullResolutionOnDemand => {
                                        self.runtime.get_or_load_image_full_from_item(&item)
                                    }
                                };
                                match loaded {
                                    Some(entry) => {
                                        if (prep.image_dims.0 == 0 || prep.image_dims.1 == 0)
                                            && entry.orig_w > 0
                                            && entry.orig_h > 0
                                        {
                                            prep.image_dims =
                                                (u64::from(entry.orig_w), u64::from(entry.orig_h));
                                        }
                                        (Some((id, entry.image)), entry.is_full_res)
                                    }
                                    None => (None, false),
                                }
                            } else if let Some(file) = prep.file_image.as_ref() {
                                match self.runtime.get_or_load_file_image_for_tier(id, file, tier) {
                                    Some(entry) => (Some((id, entry.image)), entry.is_full_res),
                                    None => {
                                        // Moved, deleted, or truncated since the probe: fall back
                                        // to the plain file list instead of retrying every frame.
                                        prep.file_image = None;
                                        prep.image_dims = (0, 0);
                                        self.item_cache.insert(id, (item.clone(), prep.clone()));
                                        (None, false)
                                    }
                                }
                            } else if item.summary.subtype == SmartSubtype::Base64 {
                                let target_edge = if want_full {
                                    FULL_GPU_MAX_EDGE
                                } else {
                                    THUMB_GPU_MAX_EDGE
                                };
                                (
                                    load_data_uri_image(item.full_text.trim(), target_edge)
                                        .map(|decoded| (id, decoded)),
                                    want_full,
                                )
                            } else {
                                (None, false)
                            };
                            self.replace_cached_image(next_img, next_full);
                        }
                        self.replace_selected_item(Some(item));
                        self.prepared_preview = Some(prep);
                    }
                    None => {
                        self.replace_selected_item(None);
                        self.prepared_preview = None;
                        self.replace_cached_image(None, false);
                        self.image_viewport.reset();
                    }
                }
            }
            Some(RowEntry::Vault(entry)) => {
                let entry = entry.clone();
                if self.cached_image_full_res {
                    for img in self.runtime.drain_full_image_cache() {
                        self.runtime.enqueue_evicted_gpu_image(img);
                    }
                }
                self.replace_selected_item(None);
                self.prepared_preview = None;
                self.replace_cached_image(None, false);
                self.image_viewport.reset();
                if self.selected_vault.as_ref().map(|e| e.id) != Some(entry.id) {
                    self.revealed_vault_secret = None;
                    self.vault_ui.reveal_password = false;
                    self.vault_ui.confirm_delete_id = None;
                }
                self.selected_vault = Some(entry);
            }
            None => {
                if self.cached_image_full_res {
                    for img in self.runtime.drain_full_image_cache() {
                        self.runtime.enqueue_evicted_gpu_image(img);
                    }
                }
                self.replace_selected_item(None);
                self.prepared_preview = None;
                self.selected_vault = None;
                self.revealed_vault_secret = None;
                self.vault_ui.reveal_password = false;
                self.vault_ui.confirm_delete_id = None;
                self.replace_cached_image(None, false);
                self.image_viewport.reset();
            }
        }
        self.sync_lan_drop_shared_clip();
    }

    /// Returns whether clip `id` renders the zoomable image preview canvas: image clips, plus
    /// file clips whose prepared preview resolved a single previewable local image file.
    pub(super) fn clip_shows_image_canvas(&self, id: ClipItemId, kind: ClipKind) -> bool {
        kind == ClipKind::Image
            || self
                .prepared_preview
                .as_ref()
                .is_some_and(|p| p.item_id == id && p.file_image.is_some())
    }

    /// Synchronizes the active right-pane preview texture between the lightweight thumbnail cache
    /// (fit-to-pane browsing) and on-demand full-resolution inspection (`1:1` / zoomed view in
    /// dual-pane mode), immediately releasing full-resolution textures when leaving inspection.
    pub fn sync_active_image_resolution(&mut self) {
        let Some(item) = self.selected_item.clone() else {
            return;
        };
        let id = item.summary.id;
        let file_image = if item.summary.kind == ClipKind::Image {
            None
        } else {
            let Some(file) = self
                .prepared_preview
                .as_ref()
                .filter(|p| p.item_id == id)
                .and_then(|p| p.file_image.clone())
            else {
                return;
            };
            Some(file)
        };
        let tier = resolve_image_preview_load_tier(self.is_slim, self.image_viewport.actual_size);
        let load = |t: ImagePreviewLoadTier| match file_image.as_ref() {
            Some(file) => self.runtime.get_or_load_file_image_for_tier(id, file, t),
            None => match t {
                ImagePreviewLoadTier::ThumbnailCacheOnly => {
                    self.runtime.warm_image_thumb_from_item(&item)
                }
                ImagePreviewLoadTier::FullResolutionOnDemand => {
                    self.runtime.get_or_load_image_full_from_item(&item)
                }
            },
        };
        match tier {
            ImagePreviewLoadTier::FullResolutionOnDemand => {
                if !self.cached_image_full_res
                    && let Some(entry) = load(tier)
                {
                    self.replace_cached_image(Some((id, entry.image)), entry.is_full_res);
                }
            }
            ImagePreviewLoadTier::ThumbnailCacheOnly => {
                if self.cached_image_full_res {
                    for img in self.runtime.drain_full_image_cache() {
                        self.runtime.enqueue_evicted_gpu_image(img);
                    }
                    if let Some(entry) = load(tier) {
                        self.replace_cached_image(Some((id, entry.image)), entry.is_full_res);
                    } else {
                        self.replace_cached_image(None, false);
                    }
                }
            }
        }
    }

    pub(super) fn select_index(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if self.rows.is_empty() {
            return;
        }
        self.clear_hover_selection_guard();
        let clamped = index.min(self.rows.len() - 1);
        if self.active_index != Some(clamped)
            || (self.selected_item.is_none() && self.selected_vault.is_none())
        {
            self.active_index = Some(clamped);
            self.close_inline_editors();
            self.text_clean_popover_open = false;
            self.text_clean_hovered_kind = None;
            self.list_state.scroll_to_reveal_item(clamped);
            if self.is_slim {
                self.revealed_vault_secret = None;
                self.vault_ui.reveal_password = false;
                let req = self.hover_preview_request_for_index(clamped, true);
                (self.on_request)(PanelRequest::HoverPreview(req));
                self.sync_lan_drop_shared_clip();
            } else {
                self.load_preview_entry();
            }
            cx.notify();
        }
    }

    pub(super) fn select_clip_by_id(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        if let Some(new_idx) = self
            .rows
            .iter()
            .position(|row| matches!(row, RowEntry::Clip(s) if s.id == id))
        {
            self.select_index(new_idx, cx);
        }
    }

    /// Returns whether jumping a clip with `clip_is_favorited` to its unfiltered timeline should
    /// be offered under the current tab, group, and search filter state.
    pub(super) fn can_jump_clip_to_timeline(&self, clip_is_favorited: bool) -> bool {
        let hide_fav = self
            .runtime
            .config()
            .snapshot_config()
            .portable
            .hide_favorites_in_all;
        resolve_timeline_jump_target(
            self.active_tab,
            self.active_group,
            &self.search_query,
            self.pending_search_query.as_deref(),
            clip_is_favorited,
            hide_fav,
        )
        .is_some()
    }

    /// Returns whether `row` supports jumping to the unfiltered timeline from the current view.
    pub(super) fn can_jump_row_to_timeline(&self, row: &RowEntry) -> bool {
        match row {
            RowEntry::Clip(summary) => self.can_jump_clip_to_timeline(summary.is_favorite),
            RowEntry::Vault(_) => false,
        }
    }

    /// Clears active search/group/tab filters, expands the list fetch window if the target clip
    /// lives deeper than `INITIAL_FETCH_LIMIT`, and centers + selects `id` inside its unfiltered
    /// timeline so neighboring historical items can be browsed immediately.
    pub(super) fn jump_to_clip_in_timeline(
        &mut self,
        id: ClipItemId,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let hide_fav = self
            .runtime
            .config()
            .snapshot_config()
            .portable
            .hide_favorites_in_all;
        let is_favorited = self
            .rows
            .iter()
            .find_map(|row| match row {
                RowEntry::Clip(s) if s.id == id => Some(s.is_favorite),
                _ => None,
            })
            .or_else(|| {
                self.selected_item
                    .as_ref()
                    .filter(|it| it.summary.id == id)
                    .map(|it| it.summary.is_favorite)
            })
            .unwrap_or(false);

        let target_tab = resolve_timeline_jump_target(
            self.active_tab,
            self.active_group,
            &self.search_query,
            self.pending_search_query.as_deref(),
            is_favorited,
            hide_fav,
        )
        .unwrap_or(if is_favorited && hide_fav {
            FilterTab::Favorites
        } else {
            FilterTab::All
        });

        let target_pos = self
            .runtime
            .history()
            .locate_clip_timeline_index(id, target_tab)
            .ok()
            .flatten();
        let Some(pos) = target_pos else {
            return false;
        };
        if !is_timeline_jump_within_fetch_ceiling(pos) {
            self.show_toast(
                cbx_config::t!("toast.timeline_jump_too_deep", limit = MAX_FETCH_LIMIT).to_string(),
                cx,
            );
            return false;
        }

        // Clear search fields BEFORE syncing `search_input` so the `InputEvent::Change` listener
        // sees `"" == self.search_query` and becomes a zero-side-effect no-op.
        self.search_debounce_task = None;
        self.pending_search_query = None;
        self.search_query.clear();
        self.search_input
            .update(cx, |state, cx| state.set_value("", window, cx));

        self.active_group = None;
        self.close_group_popover();
        self.external_context_anchor_row = None;
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.content_editing_id = None;
        self.confirm_clear_open = false;
        self.scoped_clear_ids = None;
        self.batch_manage_mode = false;
        self.batch_group_modal_open = false;
        self.color_picker = None;
        self.multi_selection.clear();
        let _ = self.stop_lan_drop_server();
        if self.is_slim {
            (self.on_request)(PanelRequest::HoverPreview(None));
        }

        if self.active_tab != target_tab {
            self.active_tab = target_tab;
            self.retarget_tab_spring(target_tab);
        }
        self.fetch_limit = compute_timeline_jump_fetch_limit(target_pos, self.fetch_limit);
        self.active_index = None;

        self.refresh_rows(cx, true, Some(id));

        let Some(new_idx) = self
            .active_index
            .filter(|&ix| matches!(self.rows.get(ix), Some(RowEntry::Clip(s)) if s.id == id))
        else {
            return false;
        };

        let cfg = self.runtime.config().snapshot_config();
        let stride = self.current_list_row_stride(&cfg).max(1.0);
        let vp_h = f32::from(self.list_state.viewport_bounds().size.height);
        let effective_h = if vp_h >= stride {
            vp_h
        } else {
            (cfg.effective_window_height() - 120.0).max(stride)
        };
        let visible_rows = ((effective_h / stride).floor() as usize).max(1);
        let top_ix = compute_centered_scroll_top_index(new_idx, self.rows.len(), visible_rows);
        self.list_state.scroll_to(ListOffset {
            item_ix: top_ix,
            offset_in_item: px(0.0),
        });
        self.list_state.scroll_to_reveal_item(new_idx);
        if self.is_slim && new_idx != 0 {
            let req = self.hover_preview_request_for_index(new_idx, true);
            (self.on_request)(PanelRequest::HoverPreview(req));
            self.sync_lan_drop_shared_clip();
        }
        cx.notify();
        self.arm_hover_selection_deadzone(Instant::now());
        self.focus_panel_host(window, cx);
        true
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_set_active_group(&mut self, group_id: Option<GroupId>, cx: &mut Context<'_, Self>) {
        self.active_group = group_id;
        self.refresh_items_with_scroll(cx, true);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_active_group(&self) -> Option<GroupId> {
        self.active_group
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_search_query(&self) -> &str {
        &self.search_query
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_selected_clip_id(&self) -> Option<ClipItemId> {
        self.active_index
            .and_then(|idx| self.rows.get(idx))
            .and_then(|row| match row {
                RowEntry::Clip(s) => Some(s.id),
                RowEntry::Vault(_) => None,
            })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_logical_scroll_top_item(&self) -> usize {
        self.list_state.logical_scroll_top().item_ix
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_set_live_search_input_focused(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.focus_for_trigger(
            cbx_shell_fsm::SearchFocusTrigger::ExplicitShortcut,
            window,
            cx,
        );
        self.search_input
            .update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
        let _ = self.flush_pending_search(cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_search_input_value(&self, cx: &gpui_kit::App) -> String {
        self.search_input.read(cx).value().to_string()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_image_zoom_pan_state(&self) -> (bool, f32, (f32, f32)) {
        (
            self.image_viewport.actual_size,
            self.image_viewport.zoom_factor,
            self.image_viewport.pan,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_set_image_zoom_pan_state(
        &mut self,
        actual_size: bool,
        zoom_factor: f32,
        pan: (f32, f32),
    ) {
        self.image_viewport.actual_size = actual_size;
        self.image_viewport.zoom_factor = zoom_factor;
        self.image_viewport.pan = pan;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_selected_item_snapshot(&self) -> Option<ClipItem> {
        self.selected_item.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_prepared_preview_item_id(&self) -> Option<ClipItemId> {
        self.prepared_preview.as_ref().map(|p| p.item_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_select_clip_by_id(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        self.select_clip_by_id(id, cx);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_cached_image_full_res(&self) -> bool {
        self.cached_image_full_res
    }

    pub(super) fn current_copied_label(&mut self) -> Option<String> {
        if let Some((label, at)) = &self.copied_feedback {
            if at.elapsed() < Duration::from_millis(1500) {
                return Some(label.clone());
            }
            self.copied_feedback = None;
        }
        None
    }

    pub(super) fn record_copied_feedback(&mut self, key: String, cx: &mut Context<'_, Self>) {
        self.copied_feedback = Some((key, Instant::now()));
        cx.notify();
        self.copied_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1550))
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel
                    .copied_feedback
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(1500))
                {
                    panel.copied_feedback = None;
                    cx.notify();
                }
            });
        }));
    }
}

/// Returns whether summoning the floating panel from hidden or mini-capsule standby should reset
/// the history list back to the latest top item (`index 0`).
///
/// Active dual-pane batch multi-select or inline editing sessions are preserved so mid-edit state
/// is never discarded unexpectedly.
pub(crate) const fn should_reset_history_on_summon(
    in_batch_mode: bool,
    editing_inline: bool,
) -> bool {
    !in_batch_mode && !editing_inline
}

#[cfg(test)]
mod summon_reset_tests {
    use super::should_reset_history_on_summon;

    #[test]
    fn summon_reset_truth_table_enforces_edit_and_batch_guards() {
        for in_batch in [false, true] {
            for editing_inline in [false, true] {
                let expected = !in_batch && !editing_inline;
                assert_eq!(
                    should_reset_history_on_summon(in_batch, editing_inline),
                    expected,
                    "summon reset decision mismatch for in_batch={in_batch}, editing_inline={editing_inline}"
                );
            }
        }
    }
}
