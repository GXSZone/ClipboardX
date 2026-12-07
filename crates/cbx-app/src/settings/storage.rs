//! Encrypted storage disk-usage breakdown, retention policy controls, data directory actions,
//! offline `.cbx` backup export/import, and asynchronous Ditto database migration.

use std::path::PathBuf;
use std::rc::Rc;

use cbx_model::{AppConfig, ClipboardPayload, SettingsTab};
use cbx_ui_primitives::{ThemePalette, input_shield, mono_font_family, was_blind_drag_consumed};
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, FontWeight, PathPromptOptions, SharedString, Window, div, px,
};

use crate::focus_driver::focus_text_input;
use crate::platform_bridge::ui_weight_bold;
use crate::runtime::{StorageBreakdown, UiEvent};

use super::SettingsView;
use super::shared::{next_cycle, section_header, soft_group};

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
                            view.storage_status = Some((
                                crate::t!(
                                    key,
                                    clips = stats.history_exported,
                                    groups = stats.groups_exported,
                                    vault = stats.vault_exported
                                )
                                .into_owned(),
                                false,
                            ));
                        }
                        Err(err) => {
                            view.storage_status = Some((err.to_string(), true));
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
                            view.storage_status = Some((
                                crate::t!(
                                    key,
                                    imported = stats.history_imported,
                                    skipped = stats.history_skipped_duplicates,
                                    vault = stats.vault_imported
                                )
                                .into_owned(),
                                false,
                            ));
                            view.refresh_tab_metrics(SettingsTab::StorageBackup);
                        }
                        Err(err) => {
                            view.storage_status = Some((err.to_string(), true));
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
                        view.storage_status = Some((
                            crate::t!(
                                "settings.storage.ditto_import_ok",
                                imported = stats.imported_items,
                                groups = stats.groups_created,
                                skipped = stats.skipped_duplicates
                            )
                            .into_owned(),
                            false,
                        ));
                        view.refresh_tab_metrics(SettingsTab::StorageBackup);
                        view.runtime.notify_ui(UiEvent::HistoryUpdated);
                    }
                    Err(err) => {
                        view.storage_status = Some((err.to_string(), true));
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

    /// Renders Storage Breakdown, retention policy, data directory, `.cbx` archive, and Ditto migration settings.
    pub(super) fn render_storage_backup(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let count = self.cached_total_count;
        let usage = self.cached_storage_usage;
        let rt_prune = Rc::clone(&self.runtime);
        let rt_reclaim = Rc::clone(&self.runtime);
        let rt_clear = Rc::clone(&self.runtime);

        div()
            .flex()
            .flex_col()
            .gap(px(11.0))
            .child(section_header(
                &crate::t!("settings.storage.total_usage"),
                Some(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_blue)
                        .child(format!(
                            "{} · {}",
                            format_storage_bytes(usage.total_bytes()),
                            crate::t!("search.count_items", count = count)
                        ))
                        .into_any_element(),
                ),
                palette,
            ))
            .child(render_storage_usage_card(usage, palette))
            .child(section_header(
                &crate::t!("settings.storage.retention_title"),
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id("settings-prune-now")
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_secondary)
                                .hover(|s| s.text_color(palette.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        let removed =
                                            rt_prune.engine.prune_retention().unwrap_or(0);
                                        let _ = rt_prune.engine.reclaim_disk_space();
                                        this.storage_status = Some((
                                            crate::t!(
                                                "settings.storage.pruned_msg",
                                                count = removed
                                            )
                                            .into_owned(),
                                            false,
                                        ));
                                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                        rt_prune.notify_ui(UiEvent::HistoryUpdated);
                                        cx.notify();
                                    }
                                }))
                                .child(crate::t!("settings.storage.prune_now").into_owned()),
                        )
                        .child(
                            div()
                                .id("settings-reclaim-disk-space")
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent_blue)
                                .hover(|s| s.text_color(palette.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        match rt_reclaim.engine.reclaim_disk_space() {
                                            Ok(()) => {
                                                this.storage_status = Some((
                                                    crate::t!("settings.storage.reclaim_done_msg")
                                                        .into_owned(),
                                                    false,
                                                ));
                                            }
                                            Err(err) => {
                                                this.storage_status = Some((
                                                    crate::t!(
                                                        "settings.storage.reclaim_err_msg",
                                                        error = err.to_string()
                                                    )
                                                    .into_owned(),
                                                    true,
                                                ));
                                            }
                                        }
                                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                        cx.notify();
                                    }
                                }))
                                .child(crate::t!("settings.storage.reclaim_space").into_owned()),
                        )
                        .child(
                            div()
                                .id("settings-clear-unpinned")
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent_red)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        let removed = rt_clear.engine.clear_unpinned().unwrap_or(0);
                                        let _ = rt_clear.engine.reclaim_disk_space();
                                        this.storage_status = Some((
                                            crate::t!(
                                                "settings.storage.clear_unpinned_msg",
                                                count = removed
                                            )
                                            .into_owned(),
                                            false,
                                        ));
                                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                        rt_clear.notify_ui(UiEvent::HistoryUpdated);
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    crate::t!("settings.storage.clear_unpinned_btn").into_owned(),
                                ),
                        )
                        .into_any_element(),
                ),
                palette,
            ))
            .child(self.render_retention_cells(cfg, palette, cx))
            .child(self.render_data_dir_card(palette, cx))
            .child(self.render_cbx_archive_header(palette, cx))
            .when(self.cbx_pass_expanded, |el| {
                el.child(
                    div()
                        .w_full()
                        .h(px(28.0))
                        .rounded(px(8.0))
                        .bg(palette.bg_window)
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .child(input_shield(
                            "cbx-pass-shield",
                            Input::new(&self.cbx_pass_input)
                                .appearance(false)
                                .bordered(false)
                                .focus_bordered(false)
                                .text_size(px(10.5))
                                .into_any_element(),
                        )),
                )
            })
            .child(self.render_cbx_action_row(palette, cx))
            .child(self.render_ditto_migration_card(palette, cx))
            .when_some(self.storage_status.clone(), |el, (msg, is_err)| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(if is_err {
                            palette.accent_red
                        } else {
                            palette.accent_green
                        })
                        .truncate()
                        .child(msg),
                )
            })
            .into_any_element()
    }

    fn render_retention_cells(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_days = Rc::clone(&self.runtime);
        let rt_items = Rc::clone(&self.runtime);
        let rt_mb = Rc::clone(&self.runtime);
        let current_mb = (cfg.retention.max_item_bytes / (1024 * 1024)).max(1);

        div()
            .w_full()
            .flex()
            .gap(px(8.0))
            .child(retention_selector_cell(
                "ret-days",
                &crate::t!("settings.storage.keep_days_label"),
                &if cfg.retention.max_days == 0 {
                    crate::t!("settings.storage.keep_days_never").into_owned()
                } else {
                    crate::t!(
                        "settings.storage.keep_days_val",
                        days = cfg.retention.max_days
                    )
                    .into_owned()
                },
                cfg.retention.max_days == 0,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_days.update_config(|c| {
                        c.retention.max_days = next_cycle(KEEP_DAYS_OPTIONS, c.retention.max_days);
                    });
                    cx.notify();
                }),
            ))
            .child(retention_selector_cell(
                "ret-items",
                &crate::t!("settings.storage.max_items_label"),
                &if cfg.retention.max_items == 0 {
                    crate::t!("settings.storage.max_items_unlimited").into_owned()
                } else {
                    crate::t!(
                        "settings.storage.max_items_val",
                        items = format_thousands(cfg.retention.max_items)
                    )
                    .into_owned()
                },
                cfg.retention.max_items == 0,
                palette,
                cx.listener(move |_, _, _, cx| {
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
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_mb.update_config(|c| {
                        let mb = next_cycle(
                            MAX_MB_OPTIONS,
                            (c.retention.max_item_bytes / (1024 * 1024)).max(1),
                        );
                        c.retention.max_item_bytes = mb * 1024 * 1024;
                    });
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    fn render_data_dir_card(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let data_dir_str = self.runtime.data_dir().to_string_lossy().into_owned();
        let dir_for_open = data_dir_str.clone();
        let dir_for_copy = data_dir_str.clone();
        let rt_copy = Rc::clone(&self.runtime);
        let rt_open = Rc::clone(&self.runtime);

        soft_group(10.0, 12.0, 6.0, palette)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(crate::t!("settings.storage.data_dir_title").into_owned()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("settings-copy-data-dir")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(6.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !was_blind_drag_consumed() {
                                            let payload = ClipboardPayload::Text {
                                                plain: dir_for_copy.clone(),
                                            };
                                            let _ = rt_copy.platform.write_clipboard(&payload);
                                            this.storage_status = Some((
                                                crate::t!("settings.storage.path_copied_msg")
                                                    .into_owned(),
                                                false,
                                            ));
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        crate::t!("settings.storage.copy_path_btn").into_owned(),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-open-data-dir")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(6.0))
                                    .bg(palette.accent_blue_soft)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.accent_blue)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !was_blind_drag_consumed()
                                            && let Err(err) = rt_open
                                                .platform
                                                .system
                                                .reveal_file_in_os(&dir_for_open)
                                        {
                                            this.storage_status = Some((
                                                crate::t!(
                                                    "settings.storage.open_dir_err",
                                                    error = err.to_string()
                                                )
                                                .into_owned(),
                                                true,
                                            ));
                                            cx.notify();
                                        }
                                    }))
                                    .child(crate::t!("settings.storage.open_dir_btn").into_owned()),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(6.0))
                    .bg(palette.bg_code)
                    .font_family(mono_font_family())
                    .text_size(px(10.0))
                    .line_height(px(14.0))
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(data_dir_str),
            )
            .into_any_element()
    }

    fn render_cbx_archive_header(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        section_header(
            &crate::t!("settings.storage.cbx_section_title"),
            Some(
                div()
                    .id("cbx-pass-toggle")
                    .cursor_pointer()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if self.cbx_pass_expanded {
                        palette.accent_blue
                    } else {
                        palette.text_secondary
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !was_blind_drag_consumed() {
                            this.cbx_pass_expanded = !this.cbx_pass_expanded;
                            if this.cbx_pass_expanded {
                                focus_text_input(&this.cbx_pass_input, None, window, cx);
                            }
                            cx.notify();
                        }
                    }))
                    .child(crate::t!("settings.storage.cbx_pass_btn").into_owned())
                    .into_any_element(),
            ),
            palette,
        )
    }

    fn render_cbx_action_row(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id("settings-cbx-export")
                    .cursor_pointer()
                    .flex_1()
                    .h(px(32.0))
                    .rounded(px(8.0))
                    .bg(palette.accent_blue)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_on_primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.open_cbx_export_picker(cx);
                        }
                    }))
                    .child(crate::t!("settings.storage.cbx_export").into_owned()),
            )
            .child(
                div()
                    .id("settings-cbx-import")
                    .cursor_pointer()
                    .flex_1()
                    .h(px(32.0))
                    .rounded(px(8.0))
                    .bg(palette.bg_elevated)
                    .hover(|s| s.bg(palette.bg_hover))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.open_cbx_import_picker(cx);
                        }
                    }))
                    .child(crate::t!("settings.storage.cbx_import").into_owned()),
            )
            .into_any_element()
    }

    fn render_ditto_migration_card(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let detected_ditto = self.cached_ditto_path.clone();
        let is_importing = self.ditto_importing;

        soft_group(10.0, 12.0, 8.0, palette)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(15.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .child(crate::t!("settings.storage.ditto_title").into_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .text_color(palette.text_muted)
                            .child(crate::t!("settings.storage.ditto_sub").into_owned()),
                    ),
            )
            .when_some(detected_ditto.as_ref(), |el, path| {
                el.child(
                    div()
                        .w_full()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(palette.accent_green_soft)
                        .text_size(px(9.5))
                        .line_height(px(13.0))
                        .text_color(palette.accent_green)
                        .truncate()
                        .child(
                            crate::t!(
                                "settings.storage.ditto_detected_hint",
                                path = path.to_string_lossy()
                            )
                            .into_owned(),
                        ),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when_some(detected_ditto, |row, path| {
                        row.child(
                            div()
                                .id("settings-ditto-quick-import")
                                .when(!is_importing, |el| el.cursor_pointer())
                                .flex_1()
                                .h(px(30.0))
                                .rounded(px(7.0))
                                .bg(if is_importing {
                                    palette.bg_selected
                                } else {
                                    palette.accent_blue
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_importing {
                                    palette.accent_blue
                                } else {
                                    palette.accent_on_primary
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !is_importing && !was_blind_drag_consumed() {
                                        this.run_ditto_import(path.clone(), cx);
                                    }
                                }))
                                .child(
                                    crate::t!("settings.storage.ditto_quick_import_btn")
                                        .into_owned(),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("settings-ditto-choose-import")
                            .when(!is_importing, |el| el.cursor_pointer())
                            .flex_1()
                            .h(px(30.0))
                            .rounded(px(7.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| {
                                if is_importing {
                                    s
                                } else {
                                    s.bg(palette.bg_hover)
                                }
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !is_importing && !was_blind_drag_consumed() {
                                    this.open_ditto_import_picker(cx);
                                }
                            }))
                            .child(crate::t!("settings.storage.ditto_choose_btn").into_owned()),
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

fn render_storage_usage_card(usage: StorageBreakdown, palette: &ThemePalette) -> AnyElement {
    let (db_pct, blob_pct, thumb_pct) = compute_storage_bar_ratios(usage);
    let segments: Vec<(f32, gpui_kit::Hsla)> = [
        (
            usage.db_bytes > 0 || usage.total_bytes() == 0,
            db_pct,
            palette.accent_blue,
        ),
        (usage.blobs_bytes > 0, blob_pct, palette.accent_purple),
        (usage.thumbs_bytes > 0, thumb_pct, palette.accent_green),
    ]
    .into_iter()
    .filter(|(show, _, _)| *show)
    .map(|(_, pct, color)| (pct, color))
    .collect();

    let seg_count = segments.len();
    let mut bar = div()
        .w_full()
        .h(px(7.0))
        .rounded(px(999.0))
        .bg(palette.bg_surface)
        .overflow_hidden()
        .flex()
        .gap(px(2.0));
    for (idx, (pct, color)) in segments.into_iter().enumerate() {
        let is_first = idx == 0;
        let is_last = idx + 1 == seg_count;
        let mut seg = div()
            .w(gpui_kit::relative(pct))
            .min_w(px(8.0))
            .h_full()
            .bg(color)
            .rounded(px(2.0));
        if is_first && is_last {
            seg = seg.rounded(px(999.0));
        } else if is_first {
            seg = seg.rounded_l(px(999.0));
        } else if is_last {
            seg = seg.rounded_r(px(999.0));
        }
        bar = bar.child(seg);
    }

    soft_group(12.0, 14.0, 9.0, palette)
        .child(bar)
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(storage_legend_dot(
                    palette.accent_blue,
                    &crate::t!(
                        "settings.storage.legend_db",
                        size = format_storage_bytes(usage.db_bytes)
                    ),
                    palette,
                ))
                .child(storage_legend_dot(
                    palette.accent_purple,
                    &crate::t!(
                        "settings.storage.legend_blobs",
                        size = format_storage_bytes(usage.blobs_bytes)
                    ),
                    palette,
                ))
                .child(storage_legend_dot(
                    palette.accent_green,
                    &crate::t!(
                        "settings.storage.legend_thumbs",
                        size = format_storage_bytes(usage.thumbs_bytes)
                    ),
                    palette,
                )),
        )
        .into_any_element()
}

fn storage_legend_dot(color: gpui_kit::Hsla, label: &str, palette: &ThemePalette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(div().size(px(6.0)).rounded(px(999.0)).bg(color))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .text_color(palette.text_muted)
                .child(label.to_owned()),
        )
        .into_any_element()
}

fn retention_selector_cell(
    id: &'static str,
    label: &str,
    value: &str,
    highlight_green: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .rounded(px(9.0))
        .bg(palette.bg_window)
        .hover(|s| s.bg(palette.bg_hover))
        .px(px(12.0))
        .py(px(9.0))
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .flex_col()
        .gap(px(3.0))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .text_color(palette.text_muted)
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(13.0))
                .line_height(px(17.0))
                .font_weight(ui_weight_bold())
                .text_color(if highlight_green {
                    palette.accent_green
                } else {
                    palette.text_primary
                })
                .child(value.to_owned()),
        )
        .into_any_element()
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
}
