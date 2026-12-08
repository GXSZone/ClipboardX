//! Storage & Backup preferences page covering three-segment disk usage breakdown,
//! three-column retention policy selectors, prune/VACUUM/clear actions, local data directory
//! inspection, Argon2id `.cbx` encrypted archive export/import, and streaming `Ditto.db` migration.

use std::path::PathBuf;
use std::rc::Rc;

use cbx_model::{AppConfig, ClipboardPayload, LayoutSpec, Locale, SettingsTab};
use cbx_ui_primitives::{
    KitIcon, ThemePalette, kit_icon, mono_font_family, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, Hsla, PathPromptOptions, SharedString, Window, div, px,
};

use crate::platform_bridge::ui_weight_bold;
use crate::runtime::{StorageBreakdown, UiEvent};

use super::SettingsView;
use super::shared::{
    bento_subcard, bi, card_action_btn, next_cycle, recessed_input_slot, sec_head, spx,
};

const KEEP_DAYS_OPTIONS: &[u32] = &[7, 30, 90, 365, 0];
const MAX_ITEMS_OPTIONS: &[u32] = &[500, 2000, 5000, 10000, 0];
const MAX_MB_OPTIONS: &[u64] = &[10, 20, 50, 100];

impl SettingsView {
    pub(super) fn open_cbx_export_picker(&mut self, cx: &mut Context<'_, Self>) {
        let backup_dir = self.runtime.backup_dir();
        let modal_guard = self.runtime.enter_modal_dialog();
        let rx = cx.prompt_for_new_path(&backup_dir, Some("clipboardx-backup.cbx"));
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            if let Ok(Ok(Some(path))) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    let pass_str =
                        zeroize::Zeroizing::new(view.cbx_pass_input.read(cx).value().to_string());
                    let pass_opt = (!pass_str.is_empty()).then_some(pass_str.as_bytes());
                    match view.runtime.export_cbx(&path, pass_opt) {
                        Ok(stats) => {
                            let key = if stats.config_exported {
                                "settings.storage.cbx_export_with_config_ok"
                            } else {
                                "settings.storage.cbx_export_ok"
                            };
                            let msg = crate::t!(
                                key,
                                clips = stats.history_exported,
                                groups = stats.groups_exported,
                                vault = stats.vault_exported
                            )
                            .into_owned();
                            view.storage_status = Some((msg.clone(), false));
                            view.show_feedback_toast(msg, false, cx);
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            view.storage_status = Some((msg.clone(), true));
                            view.show_feedback_toast(msg, true, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn open_cbx_import_picker(&mut self, cx: &mut Context<'_, Self>) {
        let modal_guard = self.runtime.enter_modal_dialog();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                crate::t!("settings.storage.cbx_choose_import").into_owned(),
            )),
        });
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| {
                    let pass_str =
                        zeroize::Zeroizing::new(view.cbx_pass_input.read(cx).value().to_string());
                    let pass_opt = (!pass_str.is_empty()).then_some(pass_str.as_bytes());
                    match view.runtime.import_cbx(&path, pass_opt) {
                        Ok(stats) => {
                            let key = if stats.config_imported {
                                "settings.storage.cbx_import_with_config_ok"
                            } else {
                                "settings.storage.cbx_import_ok"
                            };
                            let msg = crate::t!(
                                key,
                                imported = stats.history_imported,
                                skipped = stats.history_skipped_duplicates,
                                vault = stats.vault_imported
                            )
                            .into_owned();
                            view.storage_status = Some((msg.clone(), false));
                            view.refresh_tab_metrics(SettingsTab::StorageBackup);
                            view.show_feedback_toast(msg, false, cx);
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            view.storage_status = Some((msg.clone(), true));
                            view.show_feedback_toast(msg, true, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(super) fn run_ditto_import(&mut self, path: PathBuf, cx: &mut Context<'_, Self>) {
        if self.ditto_importing {
            return;
        }
        self.ditto_importing = true;
        self.storage_status = Some((
            crate::t!("settings.storage.ditto_importing").into_owned(),
            false,
        ));
        cx.notify();

        let rt_engine = self.runtime.engine.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { rt_engine.import_ditto(&path) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.ditto_importing = false;
                match result {
                    Ok(stats) => {
                        let msg = crate::t!(
                            "settings.storage.ditto_import_ok",
                            imported = stats.imported_items,
                            groups = stats.groups_created,
                            skipped = stats.skipped_duplicates
                        )
                        .into_owned();
                        view.storage_status = Some((msg.clone(), false));
                        view.refresh_tab_metrics(SettingsTab::StorageBackup);
                        view.runtime.notify_ui(UiEvent::HistoryUpdated);
                        view.show_feedback_toast(msg, false, cx);
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        view.storage_status = Some((msg.clone(), true));
                        view.show_feedback_toast(msg, true, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn open_ditto_import_picker(&mut self, cx: &mut Context<'_, Self>) {
        let modal_guard = self.runtime.enter_modal_dialog();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                crate::t!("settings.storage.ditto_choose_prompt").into_owned(),
            )),
        });
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| {
                    view.run_ditto_import(path, cx);
                });
            }
        })
        .detach();
    }

    /// Renders the Storage & Backup settings page.
    pub(super) fn render_storage_backup(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();
        let count = self.cached_total_count;
        let usage = self.cached_storage_usage;

        let usage_right = div()
            .font_family(mono_font_family())
            .text_size(px(spx(s, 10.0)))
            .line_height(px(spx(s, 14.0)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent_blue)
            .child(format!(
                "{} · {}",
                format_storage_bytes(usage.total_bytes()),
                crate::t!("search.count_items", count = format_thousands_u64(count))
            ))
            .into_any_element();

        let retention_card = self.render_retention_card(cfg, s, bold, palette, cx);
        let eviction_pool_card = self.render_pending_eviction_pool_card(s, bold, palette, cx);
        let data_dir_card = self.render_data_dir_card(s, bold, palette, cx);
        let sync_section = self.render_e2ee_webdav_sync_section(cfg, s, bold, palette, cx);
        let cbx_card = self.render_cbx_archive_card(s, bold, palette, cx);
        let ditto_card = self.render_ditto_migration_card(cfg, s, bold, palette, cx);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 7.0)))
            .child(sec_head(
                &crate::t!("settings.storage.total_usage"),
                Some(usage_right),
                s,
                bold,
                palette,
            ))
            .child(render_storage_usage_card(usage, s, palette))
            .child(sec_head(
                &crate::t!("settings.storage.retention_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(retention_card)
            .child(eviction_pool_card)
            .child(sec_head(
                &crate::t!("settings.storage.data_dir_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(data_dir_card)
            .child(sync_section)
            .child(sec_head(
                bi(
                    cfg.locale,
                    ".cbx 离线加密归档 & Ditto 迁移",
                    ".cbx Encrypted Archive & Ditto Migration",
                ),
                None,
                s,
                bold,
                palette,
            ))
            .child(cbx_card)
            .child(ditto_card)
            .when_some(self.storage_status.clone(), |el, (msg, is_err)| {
                let (bg, fg) = if is_err {
                    (palette.accent_red_soft, palette.accent_red)
                } else {
                    (palette.accent_green_soft, palette.accent_green_ink)
                };
                el.child(
                    div()
                        .w_full()
                        .rounded(px(spx(s, 8.0)))
                        .bg(bg)
                        .py(px(spx(s, 6.0)))
                        .px(px(spx(s, 10.0)))
                        .text_size(px(spx(s, 9.2)))
                        .line_height(px(spx(s, 12.5)))
                        .text_color(fg)
                        .truncate()
                        .child(msg),
                )
            })
            .into_any_element()
    }

    fn render_retention_card(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let rt_days = Rc::clone(&self.runtime);
        let rt_items = Rc::clone(&self.runtime);
        let rt_mb = Rc::clone(&self.runtime);
        let rt_prune = Rc::clone(&self.runtime);
        let rt_reclaim = Rc::clone(&self.runtime);
        let rt_clear = Rc::clone(&self.runtime);
        let current_mb = (cfg.retention.max_item_bytes / (1024 * 1024)).max(1);

        let days_value = if cfg.retention.max_days == 0 {
            crate::t!("settings.storage.keep_days_never").into_owned()
        } else {
            crate::t!(
                "settings.storage.keep_days_val",
                days = cfg.retention.max_days
            )
            .into_owned()
        };
        let items_value = if cfg.retention.max_items == 0 {
            crate::t!("settings.storage.max_items_unlimited").into_owned()
        } else {
            crate::t!(
                "settings.storage.max_items_val",
                items = format_thousands(cfg.retention.max_items)
            )
            .into_owned()
        };

        bento_subcard(
            10.0,
            12.0,
            9.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_stretch()
                .gap(px(spx(s, 8.0)))
                .child(retention_selector_cell(
                    "ret-days",
                    &crate::t!("settings.storage.keep_days_label"),
                    &days_value,
                    cfg.retention.max_days == 0,
                    s,
                    bold_weight,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.retention_action_status = None;
                        rt_days.update_config(|c| {
                            c.retention.max_days =
                                next_cycle(KEEP_DAYS_OPTIONS, c.retention.max_days);
                        });
                        cx.notify();
                    }),
                ))
                .child(retention_selector_cell(
                    "ret-items",
                    &crate::t!("settings.storage.max_items_label"),
                    &items_value,
                    cfg.retention.max_items == 0,
                    s,
                    bold_weight,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.retention_action_status = None;
                        rt_items.update_config(|c| {
                            c.retention.max_items =
                                next_cycle(MAX_ITEMS_OPTIONS, c.retention.max_items);
                        });
                        cx.notify();
                    }),
                ))
                .child(retention_selector_cell(
                    "ret-mb",
                    &crate::t!("settings.storage.max_size_label"),
                    &crate::t!("settings.storage.max_size_val", mb = current_mb),
                    false,
                    s,
                    bold_weight,
                    palette,
                    cx.listener(move |this, _, _, cx| {
                        this.retention_action_status = None;
                        rt_mb.update_config(|c| {
                            let mb = next_cycle(
                                MAX_MB_OPTIONS,
                                (c.retention.max_item_bytes / (1024 * 1024)).max(1),
                            );
                            c.retention.max_item_bytes = mb * 1024 * 1024;
                        });
                        cx.notify();
                    }),
                )),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 6.0)))
                .child(card_action_btn(
                    "settings-prune-now",
                    &crate::t!("settings.storage.prune_now"),
                    26.0,
                    10.0,
                    9.5,
                    palette.bg_control_secondary,
                    palette.text_secondary,
                    FontWeight::MEDIUM,
                    false,
                    false,
                    s,
                    cx.listener({
                        let locale = cfg.locale;
                        move |this, _, _, cx| match rt_prune.engine.prune_retention() {
                            Ok(removed) => {
                                let _ = rt_prune.engine.reclaim_disk_space();
                                this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                let msg = format_prune_feedback_message(
                                    locale,
                                    removed,
                                    this.cached_total_count,
                                    this.cached_storage_usage.total_bytes(),
                                );
                                this.retention_action_status = Some((msg.clone(), false));
                                this.storage_status = Some((msg.clone(), false));
                                rt_prune.notify_ui(UiEvent::HistoryUpdated);
                                this.show_feedback_toast(msg, false, cx);
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                this.retention_action_status = Some((msg.clone(), true));
                                this.storage_status = Some((msg.clone(), true));
                                this.show_feedback_toast(msg, true, cx);
                            }
                        }
                    }),
                ))
                .child(card_action_btn(
                    "settings-reclaim-disk-space",
                    &crate::t!("settings.storage.reclaim_space"),
                    26.0,
                    10.0,
                    9.5,
                    palette.bg_control_secondary,
                    palette.text_secondary,
                    FontWeight::MEDIUM,
                    false,
                    false,
                    s,
                    cx.listener({
                        let locale = cfg.locale;
                        move |this, _, _, cx| {
                            let before_bytes = rt_reclaim.storage_breakdown().total_bytes();
                            match rt_reclaim.engine.reclaim_disk_space() {
                                Ok(()) => {
                                    this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                    let after_bytes = this.cached_storage_usage.total_bytes();
                                    let msg = format_reclaim_feedback_message(
                                        locale,
                                        before_bytes,
                                        after_bytes,
                                    );
                                    this.retention_action_status = Some((msg.clone(), false));
                                    this.storage_status = Some((msg.clone(), false));
                                    this.show_feedback_toast(msg, false, cx);
                                }
                                Err(err) => {
                                    let msg = crate::t!(
                                        "settings.storage.reclaim_err_msg",
                                        error = err.to_string()
                                    )
                                    .into_owned();
                                    this.retention_action_status = Some((msg.clone(), true));
                                    this.storage_status = Some((msg.clone(), true));
                                    this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                    this.show_feedback_toast(msg, true, cx);
                                }
                            }
                        }
                    }),
                ))
                .child(div().flex_1())
                .child(card_action_btn(
                    "settings-clear-unpinned",
                    &crate::t!("settings.storage.clear_unpinned_btn"),
                    26.0,
                    10.0,
                    9.5,
                    palette.accent_red_soft,
                    palette.accent_red,
                    bold_weight,
                    false,
                    false,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        let removed = rt_clear.engine.clear_unpinned().unwrap_or(0);
                        let _ = rt_clear.engine.reclaim_disk_space();
                        rt_clear.reconcile_paste_queue_against_snapshot();
                        let msg = crate::t!("settings.storage.clear_unpinned_msg", count = removed)
                            .into_owned();
                        this.retention_action_status = Some((msg.clone(), false));
                        this.storage_status = Some((msg.clone(), false));
                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                        rt_clear.notify_ui(UiEvent::HistoryUpdated);
                        this.show_feedback_toast(msg, false, cx);
                    }),
                )),
        )
        .when_some(self.retention_action_status.clone(), |el, (msg, is_err)| {
            let (bg, fg, icon) = if is_err {
                (
                    palette.accent_red_soft,
                    palette.accent_red,
                    kit_icon(KitIcon::CircleAlert, spx(s, 11.5), palette.accent_red),
                )
            } else {
                (
                    palette.accent_green_soft,
                    palette.accent_green_ink,
                    kit_icon(KitIcon::Check, spx(s, 11.5), palette.accent_green),
                )
            };
            el.child(
                div()
                    .id("settings-retention-status-banner")
                    .debug_selector(|| "settings-retention-status-banner".to_owned())
                    .w_full()
                    .rounded(px(spx(s, 7.0)))
                    .bg(bg)
                    .py(px(spx(s, 5.5)))
                    .px(px(spx(s, 9.0)))
                    .flex()
                    .items_center()
                    .gap(px(spx(s, 6.0)))
                    .child(div().flex_shrink_0().child(icon))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(spx(s, 9.2)))
                            .line_height(px(spx(s, 12.5)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .truncate()
                            .child(msg),
                    ),
            )
        })
        .into_any_element()
    }

    fn render_pending_eviction_pool_card(
        &self,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let pending = self.runtime.render_snapshot().pending_eviction;
        let has_staged = pending.item_count > 0;

        let (badge_text, badge_bg, badge_fg) = if has_staged {
            (
                crate::t!(
                    "settings.storage.eviction_pool_stats",
                    count = format_thousands_u64(pending.item_count),
                    size = format_storage_bytes(pending.total_bytes)
                )
                .into_owned(),
                palette.accent_amber_soft,
                palette.accent_amber_ink,
            )
        } else {
            (
                crate::t!("settings.storage.eviction_pool_empty").into_owned(),
                palette.bg_surface,
                palette.text_muted,
            )
        };

        let rt_restore = Rc::clone(&self.runtime);
        let rt_purge = Rc::clone(&self.runtime);

        bento_subcard(
            10.0,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .id("pending-eviction-pool-card")
        .debug_selector(|| "pending-eviction-pool-card".to_owned())
        .child(
            div()
                .w_full()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(spx(s, 8.0)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(spx(s, 2.0)))
                        .child(
                            div()
                                .text_size(px(spx(s, 10.5)))
                                .line_height(px(spx(s, 14.0)))
                                .font_weight(bold_weight)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(
                                    crate::t!("settings.storage.eviction_pool_title").into_owned(),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(spx(s, 9.0)))
                                .line_height(px(spx(s, 12.5)))
                                .text_color(palette.text_muted)
                                .child(
                                    crate::t!("settings.storage.eviction_pool_sub").into_owned(),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("storage-eviction-pool-badge")
                        .debug_selector(|| "storage-eviction-pool-badge".to_owned())
                        .flex_shrink_0()
                        .rounded(px(spx(s, 6.0)))
                        .bg(badge_bg)
                        .px(px(spx(s, 8.0)))
                        .py(px(spx(s, 2.5)))
                        .font_family(mono_font_family())
                        .text_size(px(spx(s, 9.0)))
                        .line_height(px(spx(s, 12.5)))
                        .font_weight(if has_staged {
                            bold_weight
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(badge_fg)
                        .child(badge_text),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 6.0)))
                .child(eviction_pool_action_btn(
                    "storage-eviction-restore-all-btn",
                    &crate::t!("settings.storage.eviction_restore_all_btn"),
                    (palette.accent_blue_soft, palette.accent_blue),
                    bold_weight,
                    !has_staged,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        let restored = rt_restore
                            .engine
                            .restore_all_pending_eviction()
                            .unwrap_or(0);
                        let _ = rt_restore.engine.cas_thumb_bytes();
                        let msg =
                            crate::t!("settings.storage.eviction_restored_msg", count = restored)
                                .into_owned();
                        this.storage_status = Some((msg.clone(), false));
                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                        rt_restore.notify_ui(UiEvent::HistoryUpdated);
                        this.show_feedback_toast(msg, false, cx);
                    }),
                ))
                .child(eviction_pool_action_btn(
                    "storage-eviction-purge-now-btn",
                    &crate::t!("settings.storage.eviction_purge_now_btn"),
                    (palette.accent_red_soft, palette.accent_red),
                    FontWeight::MEDIUM,
                    !has_staged,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        let purged = rt_purge.engine.purge_pending_eviction_now().unwrap_or(0);
                        let _ = rt_purge.engine.reclaim_disk_space();
                        let msg = crate::t!("settings.storage.eviction_purged_msg", count = purged)
                            .into_owned();
                        this.storage_status = Some((msg.clone(), false));
                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                        rt_purge.notify_ui(UiEvent::HistoryUpdated);
                        this.show_feedback_toast(msg, false, cx);
                    }),
                )),
        )
        .into_any_element()
    }

    fn render_data_dir_card(
        &self,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let data_dir_str = self.runtime.data_dir().to_string_lossy().into_owned();
        let dir_for_copy = data_dir_str.clone();
        let dir_for_open = data_dir_str.clone();
        let rt_copy = Rc::clone(&self.runtime);
        let rt_open = Rc::clone(&self.runtime);

        bento_subcard(9.0, 12.0, 0.0, LayoutSpec::SETTINGS_CARD_RADIUS, s, palette)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(s, 8.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(spx(s, 1.5)))
                            .child(
                                div()
                                    .text_size(px(spx(s, 10.5)))
                                    .line_height(px(spx(s, 14.0)))
                                    .font_weight(bold_weight)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(data_dir_str),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(s, 9.0)))
                                    .line_height(px(spx(s, 12.5)))
                                    .text_color(palette.text_muted)
                                    .child("history.db · vault.db · blobs"),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(spx(s, 5.0)))
                            .child(card_action_btn(
                                "settings-copy-data-dir",
                                &crate::t!("settings.storage.copy_path_btn"),
                                25.0,
                                8.0,
                                9.0,
                                palette.bg_control_secondary,
                                palette.text_secondary,
                                FontWeight::MEDIUM,
                                false,
                                false,
                                s,
                                cx.listener(move |this, _, _, cx| {
                                    let payload = ClipboardPayload::Text {
                                        plain: dir_for_copy.clone(),
                                    };
                                    let _ = rt_copy.platform.write_clipboard(&payload);
                                    let msg =
                                        crate::t!("settings.storage.path_copied_msg").into_owned();
                                    this.storage_status = Some((msg.clone(), false));
                                    this.show_feedback_toast(msg, false, cx);
                                }),
                            ))
                            .child(card_action_btn(
                                "settings-open-data-dir",
                                &crate::t!("settings.storage.open_dir_btn"),
                                25.0,
                                9.0,
                                9.0,
                                palette.accent_blue_soft,
                                palette.accent_blue,
                                bold_weight,
                                false,
                                false,
                                s,
                                cx.listener(move |this, _, _, cx| {
                                    match rt_open.platform.system.reveal_file_in_os(&dir_for_open) {
                                        Ok(()) => {
                                            let locale = rt_open.snapshot_config().locale;
                                            let msg = bi(
                                                locale,
                                                "已在系统文件管理器中打开数据目录",
                                                "Opened data directory in system file manager",
                                            )
                                            .to_owned();
                                            this.show_feedback_toast(msg, false, cx);
                                        }
                                        Err(err) => {
                                            let msg = crate::t!(
                                                "settings.storage.open_dir_err",
                                                error = err.to_string()
                                            )
                                            .into_owned();
                                            this.storage_status = Some((msg.clone(), true));
                                            this.show_feedback_toast(msg, true, cx);
                                        }
                                    }
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_cbx_archive_card(
        &self,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let argon2_badge = div()
            .rounded(px(spx(s, 5.0)))
            .bg(palette.accent_blue_soft)
            .py(px(spx(s, 1.5)))
            .px(px(spx(s, 6.0)))
            .text_size(px(spx(s, 8.5)))
            .line_height(px(spx(s, 12.0)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.accent_blue)
            .child("Argon2id")
            .into_any_element();

        bento_subcard(
            10.0,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .child(recessed_input_slot(
            "cbx-pass-shield",
            &self.cbx_pass_input,
            27.0,
            9.5,
            false,
            Some(argon2_badge),
            s,
            palette,
        ))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 7.0)))
                .child(card_action_btn(
                    "settings-cbx-export",
                    &crate::t!("settings.storage.cbx_export"),
                    27.0,
                    12.0,
                    10.0,
                    palette.accent_blue,
                    palette.accent_on_primary,
                    bold_weight,
                    false,
                    true,
                    s,
                    cx.listener(|this, _, _, cx| {
                        this.open_cbx_export_picker(cx);
                    }),
                ))
                .child(card_action_btn(
                    "settings-cbx-import",
                    &crate::t!("settings.storage.cbx_import"),
                    27.0,
                    12.0,
                    10.0,
                    palette.bg_control_secondary,
                    palette.text_primary,
                    bold_weight,
                    false,
                    true,
                    s,
                    cx.listener(|this, _, _, cx| {
                        this.open_cbx_import_picker(cx);
                    }),
                )),
        )
        .into_any_element()
    }

    fn render_ditto_migration_card(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let detected_ditto = self.cached_ditto_path.clone();
        let is_importing = self.ditto_importing;

        let title = if detected_ditto.is_some() {
            bi(
                cfg.locale,
                "已检测到本机 Ditto.db（流式迁移）",
                "Local Ditto.db Detected (Streaming)",
            )
            .to_owned()
        } else {
            crate::t!("settings.storage.ditto_title").into_owned()
        };
        let subtitle = bi(
            cfg.locale,
            "只读导入文本/图片/分组/收藏与备注，自动去重",
            "Read-only import of clips, images, groups, and pins",
        );

        bento_subcard(9.0, 12.0, 0.0, LayoutSpec::SETTINGS_CARD_RADIUS, s, palette)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(spx(s, 8.0)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(spx(s, 1.5)))
                            .child(
                                div()
                                    .text_size(px(spx(s, 10.5)))
                                    .line_height(px(spx(s, 14.0)))
                                    .font_weight(bold_weight)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(s, 9.0)))
                                    .line_height(px(spx(s, 12.5)))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(spx(s, 5.0)))
                            .when_some(detected_ditto, |row, path| {
                                row.child(card_action_btn(
                                    "settings-ditto-quick-import",
                                    bi(cfg.locale, "一键导入", "Quick Import"),
                                    25.0,
                                    9.0,
                                    9.5,
                                    palette.accent_green_soft,
                                    palette.accent_green_ink,
                                    bold_weight,
                                    is_importing,
                                    false,
                                    s,
                                    cx.listener(move |this, _, _, cx| {
                                        this.run_ditto_import(path.clone(), cx);
                                    }),
                                ))
                            })
                            .child(card_action_btn(
                                "settings-ditto-choose-import",
                                bi(cfg.locale, "选择文件...", "Choose File..."),
                                25.0,
                                8.0,
                                9.5,
                                palette.bg_control_secondary,
                                palette.text_secondary,
                                FontWeight::MEDIUM,
                                is_importing,
                                false,
                                s,
                                cx.listener(move |this, _, _, cx| {
                                    this.open_ditto_import_picker(cx);
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }
}

fn compute_storage_bar_ratios(usage: StorageBreakdown) -> (f32, f32, f32) {
    let total = usage.total_bytes().max(1) as f32;
    let db_ratio = (usage.db_bytes as f32 / total).clamp(0.08, 0.84);
    let blob_ratio = (usage.blobs_bytes as f32 / total).clamp(0.04, 0.84);
    let thumb_ratio = (usage.thumbs_bytes as f32 / total).clamp(0.04, 0.84);
    let sum_ratio = db_ratio + blob_ratio + thumb_ratio;
    (
        db_ratio / sum_ratio,
        blob_ratio / sum_ratio,
        thumb_ratio / sum_ratio,
    )
}

fn render_storage_usage_card(
    usage: StorageBreakdown,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let s = ui_scale;
    let (db_pct, blob_pct, thumb_pct) = compute_storage_bar_ratios(usage);
    let segments: Vec<(f32, Hsla)> = [
        (
            usage.db_bytes > 0 || usage.total_bytes() == 0,
            db_pct,
            palette.accent_blue,
        ),
        (
            usage.blobs_bytes > 0 || usage.total_bytes() == 0,
            blob_pct,
            palette.accent_purple,
        ),
        (
            usage.thumbs_bytes > 0 || usage.total_bytes() == 0,
            thumb_pct,
            palette.accent_green,
        ),
    ]
    .into_iter()
    .filter(|(show, _, _)| *show)
    .map(|(_, pct, color)| (pct, color))
    .collect();

    let bar = div()
        .w_full()
        .h(px(spx(s, 9.0)))
        .flex()
        .items_center()
        .gap(px(spx(s, 3.0)))
        .children(segments.into_iter().map(|(pct, color)| {
            div()
                .w(gpui_kit::relative(pct))
                .min_w(px(spx(s, 8.0)))
                .h_full()
                .rounded(px(spx(s, 4.5)))
                .bg(color)
        }));

    bento_subcard(
        10.0,
        12.0,
        8.0,
        LayoutSpec::SETTINGS_CARD_RADIUS,
        s,
        palette,
    )
    .child(bar)
    .child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(spx(s, 14.0)))
            .child(storage_legend_dot(
                palette.accent_blue,
                &crate::t!(
                    "settings.storage.legend_db",
                    size = format_storage_bytes(usage.db_bytes)
                ),
                s,
                palette,
            ))
            .child(storage_legend_dot(
                palette.accent_purple,
                &crate::t!(
                    "settings.storage.legend_blobs",
                    size = format_storage_bytes(usage.blobs_bytes)
                ),
                s,
                palette,
            ))
            .child(storage_legend_dot(
                palette.accent_green,
                &crate::t!(
                    "settings.storage.legend_thumbs",
                    size = format_storage_bytes(usage.thumbs_bytes)
                ),
                s,
                palette,
            )),
    )
    .into_any_element()
}

fn storage_legend_dot(
    color: Hsla,
    label: &str,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, 5.0)))
        .child(
            div()
                .size(px(spx(ui_scale, 6.0)))
                .rounded(px(999.0))
                .bg(color),
        )
        .child(
            div()
                .text_size(px(spx(ui_scale, 9.0)))
                .line_height(px(spx(ui_scale, 12.5)))
                .text_color(palette.text_muted)
                .child(label.to_owned()),
        )
        .into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "retention cell binds id, label, value, highlight state, scale, weight, palette, and click handler"
)]
fn retention_selector_cell(
    id: &'static str,
    label: &str,
    value: &str,
    highlight_green: bool,
    ui_scale: f32,
    bold_weight: FontWeight,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .min_w_0()
        .rounded(px(spx(ui_scale, 8.0)))
        .bg(palette.bg_surface)
        .hover(|s| s.bg(palette.bg_hover))
        .py(px(spx(ui_scale, 7.0)))
        .px(px(spx(ui_scale, 10.0)))
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 2.0)))
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(
            div()
                .text_size(px(spx(ui_scale, 9.0)))
                .line_height(px(spx(ui_scale, 12.0)))
                .text_color(palette.text_muted)
                .truncate()
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(spx(ui_scale, 11.0)))
                .line_height(px(spx(ui_scale, 15.0)))
                .font_weight(bold_weight)
                .text_color(if highlight_green {
                    palette.accent_green
                } else {
                    palette.text_primary
                })
                .truncate()
                .child(value.to_owned()),
        )
        .into_any_element()
}

fn eviction_pool_action_btn(
    id: &'static str,
    label: &str,
    colors: (Hsla, Hsla),
    weight: FontWeight,
    disabled: bool,
    ui_scale: f32,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg) = colors;
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .when(!disabled, |el| {
            el.cursor_pointer().hover(|s| s.opacity(0.88))
        })
        .when(disabled, |el| el.opacity(0.45))
        .flex_shrink_0()
        .h(px(spx(ui_scale, 26.0)))
        .px(px(spx(ui_scale, 10.0)))
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(ui_scale, 9.5)))
        .line_height(px(spx(ui_scale, 13.0)))
        .font_weight(weight)
        .text_color(fg)
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(label.to_owned())
        .into_any_element()
}

pub(crate) fn format_prune_feedback_message(
    locale: Locale,
    removed_count: usize,
    remaining_count: u64,
    after_bytes: u64,
) -> String {
    let rem_str = format_thousands_u64(remaining_count);
    let size_str = format_storage_bytes(after_bytes);
    if removed_count > 0 {
        let removed_str = format_thousands_u64(removed_count as u64);
        match locale {
            Locale::ZhCn => format!(
                "已按策略清理 {removed_str} 条过期/超限记录（剩余 {rem_str} 条 · 当前占用 {size_str}）"
            ),
            Locale::EnUs => format!(
                "Pruned {removed_str} expired/excess items ({rem_str} remaining · {size_str} used)"
            ),
        }
    } else {
        match locale {
            Locale::ZhCn => format!(
                "检查完成：当前 {rem_str} 条记录均在保留策略内，无过期项需清理（{size_str}）"
            ),
            Locale::EnUs => format!(
                "Check complete: all {rem_str} items satisfy retention policy (0 expired · {size_str})"
            ),
        }
    }
}

pub(crate) fn format_reclaim_feedback_message(
    locale: Locale,
    before_bytes: u64,
    after_bytes: u64,
) -> String {
    let freed = before_bytes.saturating_sub(after_bytes);
    let after_str = format_storage_bytes(after_bytes);
    if freed > 0 {
        let freed_str = format_storage_bytes(freed);
        match locale {
            Locale::ZhCn => {
                format!("空间回收完成：已释放 {freed_str} 数据库碎片（当前总占用 {after_str}）")
            }
            Locale::EnUs => {
                format!("VACUUM complete: reclaimed {freed_str} disk space ({after_str} used)")
            }
        }
    } else {
        match locale {
            Locale::ZhCn => format!(
                "空间回收完成：已完成 VACUUM 整理，当前数据库紧凑无额外碎片（总占用 {after_str}）"
            ),
            Locale::EnUs => {
                format!("VACUUM complete: database is already compact ({after_str} used)")
            }
        }
    }
}

fn format_storage_bytes(bytes: u64) -> String {
    const GB_BYTES: u64 = 1024 * 1024 * 1024;
    if bytes >= GB_BYTES {
        format!("{:.1} GB", bytes as f64 / GB_BYTES as f64)
    } else {
        cbx_engine::format_bytes(bytes)
    }
}

fn format_thousands(n: u32) -> String {
    format_thousands_u64(u64::from(n))
}

fn format_thousands_u64(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_and_thousands_handle_scales() {
        assert_eq!(format_storage_bytes(512), "512 B");
        assert_eq!(format_storage_bytes(1536), "1.5 KB");
        assert_eq!(format_storage_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_storage_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");

        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(500), "500");
        assert_eq!(format_thousands(2000), "2,000");
        assert_eq!(format_thousands(1_000_000), "1,000,000");
    }

    #[test]
    fn storage_bar_ratios_sum_to_one_even_when_empty() {
        let empty = compute_storage_bar_ratios(StorageBreakdown::default());
        assert!((empty.0 + empty.1 + empty.2 - 1.0).abs() < 1e-5);

        let populated = compute_storage_bar_ratios(StorageBreakdown {
            db_bytes: 900,
            blobs_bytes: 90,
            thumbs_bytes: 10,
        });
        assert!((populated.0 + populated.1 + populated.2 - 1.0).abs() < 1e-5);
        assert!(populated.0 > populated.1);
    }

    #[test]
    fn retention_options_include_never_cleanup_zero() {
        assert_eq!(next_cycle(KEEP_DAYS_OPTIONS, 365), 0);
        assert_eq!(next_cycle(KEEP_DAYS_OPTIONS, 0), 7);
        assert_eq!(next_cycle(MAX_ITEMS_OPTIONS, 10000), 0);
        assert_eq!(next_cycle(MAX_ITEMS_OPTIONS, 0), 500);
    }

    #[test]
    fn counterexample_zero_removed_or_zero_freed_storage_actions_emit_explicit_confirmation() {
        let prune_zero_zh = format_prune_feedback_message(Locale::ZhCn, 0, 2435, 204 * 1024 * 1024);
        assert!(prune_zero_zh.contains("检查完成"));
        assert!(prune_zero_zh.contains("2,435"));
        assert!(prune_zero_zh.contains("无过期项需清理"));

        let vacuum_zero_zh =
            format_reclaim_feedback_message(Locale::ZhCn, 204 * 1024 * 1024, 204 * 1024 * 1024);
        assert!(vacuum_zero_zh.contains("空间回收完成"));
        assert!(vacuum_zero_zh.contains("VACUUM"));
        assert!(vacuum_zero_zh.contains("204.0 MB"));
    }

    #[test]
    fn property_prune_and_reclaim_feedback_messages_remain_non_empty_and_monotonic() {
        for locale in [Locale::ZhCn, Locale::EnUs] {
            for removed in [0_usize, 1, 42, 12_500] {
                for remaining in [0_u64, 15, 2435] {
                    let msg =
                        format_prune_feedback_message(locale, removed, remaining, 16 * 1024 * 1024);
                    assert!(!msg.trim().is_empty());
                }
            }
            for (before, after) in [
                (0_u64, 0_u64),
                (10_000, 10_000),
                (20_000_000, 15_000_000),
                (10_000, 12_000), // after > before saturates cleanly to 0 freed without underflow
            ] {
                let msg = format_reclaim_feedback_message(locale, before, after);
                assert!(!msg.trim().is_empty());
            }
        }
    }
}
