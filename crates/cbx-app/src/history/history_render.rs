//! Root `Render` implementation for [`HistoryPanel`]: assembles the list, right pane, footer,
//! toast banner and modal/popover overlays into the single panel element tree.
//!
//! Moved verbatim from `history/mod.rs`; behavior is unchanged.

use super::*;

impl Render for HistoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.runtime.flush_evicted_gpu_images(Some(window), cx);
        self.step_tab_spring_frame(window, cx);
        self.sync_search_placeholder_for_tab(false, window, cx);

        let palette = self.palette.clone();
        let cfg = self.runtime.snapshot_config();
        let ui_scale = cfg.ui_scale_factor();
        let drawer_open = self
            .drawer_transition
            .map_or(if self.is_slim { 0.0 } else { 1.0 }, |dt| {
                dt.open.clamp(0.0, 1.0)
            });
        let is_accounts = self.active_tab == FilterTab::Accounts;
        let left_list_width = if is_accounts {
            cfg.scaled_vault_left_list_width()
        } else {
            cfg.scaled_left_list_width()
        };
        let drawer_layout = self
            .drawer_transition
            .map(|dt| compute_drawer_layout(dt, left_list_width, ui_scale));
        let slim_visual = if self.drawer_transition.is_some() {
            drawer_open < 0.5
        } else {
            self.is_slim
        };

        if !slim_visual
            && !is_accounts
            && self.content_editing_id.is_none()
            && let (Some(item), Some(prep)) = (&self.selected_item, &self.prepared_preview)
            && matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText)
        {
            let text_opt = if cfg.portable.mask_sensitive_preview
                && self.revealed_sensitive_id != Some(item.summary.id)
                && let Some(sens) = prep.semantic.sensitive.as_ref()
            {
                Some(sens.masked_preview.as_str())
            } else {
                match item.summary.subtype {
                    SmartSubtype::Plain => Some(prep.plain_truncated.as_str()),
                    SmartSubtype::Code | SmartSubtype::Json => Some(prep.code_visible.as_str()),
                    _ => None,
                }
            };
            if let Some(text) = text_opt {
                let sig = (item.summary.id, preview_text_fingerprint(text), text.len());
                if self.last_synced_preview_sig != Some(sig) {
                    self.last_synced_preview_sig = Some(sig);
                    let bounded = clamp_textarea_preview_text(text);
                    sync_readonly_textarea(&self.preview_textarea, &bounded, window, cx);
                }
            }
        }

        if self
            .lan_drop
            .as_ref()
            .is_some_and(LanDropModalState::has_pending_received)
        {
            let weak = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = weak.update(cx, |this, cx| {
                    let _ = this.sync_lan_drop_received(cx);
                });
            });
        }
        self.sync_pending_toast(cx);
        let copied_badge = self.current_copied_label();
        let is_paused = self.runtime.is_paused();
        let vault_unlocked = self.runtime.render_snapshot().vault_unlocked;
        if !vault_unlocked
            && (self.vault_ui.editor_open
                || self.selected_vault.is_some()
                || self.revealed_vault_secret.is_some()
                || self.rows.iter().any(|r| matches!(r, RowEntry::Vault(_))))
        {
            self.selected_vault = None;
            self.revealed_vault_secret = None;
            self.vault_ui.clear_sensitive_editor(window, cx);
            if is_accounts {
                self.rows = Rc::from([]);
                self.total_count = 0;
                self.active_index = None;
            } else {
                let filtered: Vec<RowEntry> = self
                    .rows
                    .iter()
                    .filter(|r| !matches!(r, RowEntry::Vault(_)))
                    .cloned()
                    .collect();
                self.rows = Rc::from(filtered);
                if let Some(idx) = self.active_index
                    && idx >= self.rows.len()
                {
                    self.active_index = self.rows.len().checked_sub(1);
                }
            }
            let stride = self.current_list_row_stride(&cfg);
            self.list_state
                .reset_with_uniform_height(self.rows.len(), px(stride));
            if self.is_slim {
                (self.on_request)(PanelRequest::HoverPreview(None));
            }
        }

        let show_right = drawer_layout.map_or(!self.is_slim, |l| l.show_right_drawer);
        let show_slim_locked_vault = !show_right && slim_visual && is_accounts && !vault_unlocked;

        let pad_top = drawer_layout
            .map_or(spx(ui_scale, if slim_visual { 9.0 } else { 10.0 }), |l| {
                l.pad_top
            });
        let pad_bottom = drawer_layout.map_or(spx(ui_scale, 9.0), |l| l.pad_bottom);
        let body_px = drawer_layout.map_or(spx(ui_scale, 10.0), |l| l.body_px);
        let outer_gap = drawer_layout
            .map_or(spx(ui_scale, if slim_visual { 6.0 } else { 7.0 }), |l| {
                l.outer_gap
            });
        let body_gap = drawer_layout.map_or(
            if show_right {
                spx(ui_scale, cbx_model::LayoutSpec::DUAL_COLUMN_GAP)
            } else {
                0.0
            },
            |l| l.body_gap,
        );

        let raw_win_w =
            (f32::from(window.viewport_size().width) - window_shadow_margin() * 2.0).round();
        let raw_win_h =
            (f32::from(window.viewport_size().height) - window_shadow_margin() * 2.0).round();
        let effective_win_w = if raw_win_w >= 200.0 {
            raw_win_w
        } else if slim_visual {
            cfg.effective_slim_width()
        } else {
            cfg.effective_dual_width()
        };
        let effective_win_h = if raw_win_h >= 200.0 {
            raw_win_h
        } else {
            cfg.effective_window_height()
        };
        let right_pane_width = if let Some(layout) = drawer_layout {
            layout.target_right_w
        } else if show_right {
            (effective_win_w - body_px * 2.0 - left_list_width - body_gap).max(160.0)
        } else {
            (effective_win_w - body_px * 2.0).max(160.0)
        };
        self.last_panel_height = effective_win_h;
        let want_full_image =
            resolve_image_preview_load_tier(self.is_slim, self.image_viewport.actual_size)
                == ImagePreviewLoadTier::FullResolutionOnDemand;

        let count_text = if is_accounts {
            crate::t!("vault.count_entries", count = self.total_count).to_string()
        } else {
            crate::t!("search.count_items", count = self.total_count).to_string()
        };

        if show_right
            && (self.selected_item.is_none()
                || self.selected_item.as_ref().is_some_and(|item| {
                    self.clip_shows_image_canvas(item.summary.id, item.summary.kind)
                        && (self
                            .cached_image
                            .as_ref()
                            .is_none_or(|(cid, _)| *cid != item.summary.id)
                            || self.cached_image_full_res != want_full_image)
                }))
        {
            self.load_preview_entry();
        }
        self.runtime.flush_evicted_gpu_images(Some(window), cx);
        self.schedule_deferred_allocator_trim_if_needed(cx);

        let cached_image = self.selected_item.as_ref().and_then(|item| {
            self.cached_image
                .as_ref()
                .filter(|(cached_id, _)| *cached_id == item.summary.id)
                .map(|(_, img)| img.clone())
        });

        let has_update_badge = self.runtime.update_status().has_actionable_update();

        let mut right_pane = if show_right || show_slim_locked_vault {
            Some(self.build_right_pane(
                vault_unlocked,
                &cfg,
                right_pane_width,
                cached_image,
                copied_badge.as_deref(),
                &palette,
                cx,
            ))
        } else {
            None
        };

        let chrome = PanelChromeCtx {
            palette: &palette,
            drawer_open,
            in_drawer_transition: drawer_layout.is_some(),
            extra_chrome_opacity: drawer_layout.map_or(if self.is_slim { 0.0 } else { 1.0 }, |l| {
                l.extra_chrome_opacity
            }),
            slim_visual,
            is_accounts,
            vault_unlocked,
            vault_policy: cfg.local.vault_unlock_policy,
            vault_timeout_minutes: cfg.local.vault_timeout_minutes,
            is_paused,
            mask_sensitive: cfg.portable.mask_sensitive_preview,
            is_compact_single_line: cfg.portable.list_item_style
                == ListItemStyle::CompactSingleLine,
            has_update_badge,
            ui_scale,
            left_list_width: drawer_layout.map_or(left_list_width, |l| l.left_w),
            body_gap,
        };

        let top_bar = self.render_top_bar(&chrome, cx);
        let filter_strip = self.render_filter_strip(&chrome, cx);
        let quick_tag_strip =
            self.render_quick_tag_filter_strip(slim_visual, is_accounts, ui_scale, &palette, cx);
        let batch_header_strip =
            self.render_batch_manage_header_strip(slim_visual, is_accounts, ui_scale, &palette, cx);
        let paste_queue_banner =
            self.render_paste_queue_banner(slim_visual, ui_scale, &palette, cx);
        let update_banner = self.render_update_banner(slim_visual, ui_scale, &palette, cx);
        let list_body = if show_slim_locked_vault {
            right_pane
                .take()
                .unwrap_or_else(|| div().into_any_element())
        } else {
            self.render_history_list(&chrome, cx)
        };
        let footer_bar = self.render_footer_bar(&chrome, count_text, cx);
        let toast_banner = self.render_toast_banner(slim_visual, ui_scale, body_px, &palette, cx);
        let batch_group_modal = self.render_batch_group_modal(ui_scale, &palette, cx);
        let note_group_modal = self.render_note_and_group_modal(ui_scale, &palette, cx);
        let confirm_clear_modal = self.render_confirm_clear_modal(ui_scale, &palette, cx);
        let color_picker_modal = self.render_color_picker_modal(ui_scale, &palette, cx);
        let lan_drop_modal = self.render_lan_drop_modal(ui_scale, &palette, cx);
        let group_popover_overlay =
            self.render_group_popover_overlay(slim_visual, ui_scale, &palette, cx);
        let toolbox_popover_overlay =
            self.render_toolbox_popover_overlay(slim_visual, ui_scale, &palette, cx);
        let text_clean_popover_overlay = self.render_text_clean_popover_overlay(
            slim_visual,
            effective_win_w,
            left_list_width,
            body_px,
            body_gap,
            right_pane_width,
            ui_scale,
            &palette,
            cx,
        );

        let row_drag_listener = {
            let weak_move = cx.weak_entity();
            let weak_up = cx.weak_entity();
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let weak_move = weak_move.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let _ = weak_move.update(cx, |this, cx| {
                            this.observe_window_pointer_move(ev.position);
                            if this.row_icon_drag.is_some() {
                                this.handle_row_icon_drag_move(ev, window, cx);
                            }
                        });
                    });
                    let weak_up = weak_up.clone();
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                        if !phase.capture() || ev.button != MouseButton::Left {
                            return;
                        }
                        let _ = weak_up.update(cx, |this, cx| {
                            if this.row_icon_drag.is_some() {
                                this.handle_row_icon_drag_end(ev, window, cx);
                            }
                        });
                    });
                },
            )
            .absolute()
            .size(px(0.0))
        };

        let subform_focused = self.is_subform_focused(window, cx);
        div()
            .id("clipboardx-history-root")
            .track_focus(&self.focus_handle)
            .when(!subform_focused, |el| {
                el.key_context(actions::HISTORY_PANEL_KEY_CONTEXT)
            })
            .on_action(cx.listener(Self::handle_cycle_next_filter_tab))
            .on_action(cx.listener(Self::handle_cycle_prev_filter_tab))
            .capture_key_down(cx.listener(Self::handle_capture_key_down))
            .relative()
            .size_full()
            .rounded(px(cbx_model::LayoutSpec::WINDOW_RADIUS))
            .bg(palette.bg_window)
            .pt(px(pad_top))
            .pb(px(pad_bottom))
            .px(px(body_px))
            .font_family(ui_font_family())
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .gap(px(outer_gap))
            .overflow_hidden()
            .child(row_drag_listener)
            .child(top_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .gap(px(body_gap))
                    .child(
                        div()
                            .when_some(drawer_layout, |el, layout| {
                                el.w(px(layout.left_w)).flex_shrink_0()
                            })
                            .when(drawer_layout.is_none() && show_right, |el| {
                                el.w(px(left_list_width)).flex_shrink_0()
                            })
                            .when(drawer_layout.is_none() && !show_right, |el| {
                                el.flex_1().min_w_0()
                            })
                            .h_full()
                            .flex()
                            .flex_col()
                            .gap(px(outer_gap))
                            .overflow_hidden()
                            .child(filter_strip)
                            .when_some(quick_tag_strip, |el, strip| el.child(strip))
                            .when_some(batch_header_strip, |el, strip| el.child(strip))
                            .when_some(paste_queue_banner, |el, banner| el.child(banner))
                            .when_some(update_banner, |el, banner| el.child(banner))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .overflow_hidden()
                                    .child(list_body),
                            ),
                    )
                    .when(show_right, |el| {
                        if let Some(layout) = drawer_layout {
                            el.child(
                                div()
                                    .w(px(layout.right_viewport_w))
                                    .flex_shrink_0()
                                    .h_full()
                                    .overflow_hidden()
                                    .when_some(right_pane, |d, pane| {
                                        d.child(
                                            div()
                                                .relative()
                                                .left(px(layout.right_slide_x))
                                                .w(px(layout.target_right_w))
                                                .h_full()
                                                .flex_shrink_0()
                                                .opacity(layout.right_opacity)
                                                .child(pane),
                                        )
                                    }),
                            )
                        } else {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .overflow_hidden()
                                    .when_some(right_pane, |d, pane| d.child(pane)),
                            )
                        }
                    }),
            )
            .child(footer_bar)
            .when_some(toast_banner, |el, banner| el.child(banner))
            .when_some(batch_group_modal, |el, modal| el.child(modal))
            .when_some(note_group_modal, |el, modal| el.child(modal))
            .when_some(confirm_clear_modal, |el, modal| el.child(modal))
            .when_some(color_picker_modal, |el, modal| el.child(modal))
            .when_some(lan_drop_modal, |el, modal| el.child(modal))
            .when_some(group_popover_overlay, |el, overlay| el.child(overlay))
            .when_some(toolbox_popover_overlay, |el, overlay| el.child(overlay))
            .when_some(text_clean_popover_overlay, |el, overlay| el.child(overlay))
    }
}
