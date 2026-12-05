use std::path::PathBuf;
use std::rc::Rc;

use clipboardx_model::{AppConfig, ClipboardPayload, LayoutSpec, PlatformBridge, SettingsTab};
use clipboardx_platform::reveal_file_in_os;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Focusable, FontWeight, MouseButton, PathPromptOptions, SharedString,
    Window, div, px,
};
use rust_i18n::t;

use crate::icons::{input_shield, reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::state::StorageBreakdown;
use crate::theme::{GlassTokens, ThemePalette, mono_font_family, ui_weight_bold};

use super::SettingsView;
use super::shared::{
    next_cycle, pill_input_well, primary_cta_pill, secondary_pill, section_header, soft_group,
};

const KEEP_DAYS_OPTIONS: &[u32] = &[7, 30, 90, 365, 0];
const MAX_ITEMS_OPTIONS: &[u32] = &[500, 2000, 5000, 10000, 0];
const MAX_MB_OPTIONS: &[u64] = &[10, 20, 50, 100];

impl SettingsView {
    pub(super) fn open_cbx_export_picker(&mut self, cx: &mut Context<'_, Self>) {
        let backup_dir = self.runtime.backup_dir();
        let rx = cx.prompt_for_new_path(&backup_dir, Some("clipboardx-backup.cbx"));
        cx.spawn(async move |this, cx| {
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
                                t!(
                                    key,
                                    clips = stats.history_exported,
                                    groups = stats.groups_exported,
                                    vault = stats.vault_exported
                                )
                                .to_string(),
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
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                t!("settings.storage.cbx_choose_import").to_string(),
            )),
        });
        cx.spawn(async move |this, cx| {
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
                                t!(
                                    key,
                                    imported = stats.history_imported,
                                    skipped = stats.history_skipped_duplicates,
                                    vault = stats.vault_imported
                                )
                                .to_string(),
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
        self.storage_status = Some((t!("settings.storage.ditto_importing").to_string(), false));
        cx.notify();

        let service = self.runtime.service.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { clipboardx_core::import_ditto_database(service.store(), &path) },
                )
                .await;
            let _ = this.update(cx, |view, cx| {
                view.ditto_importing = false;
                match result {
                    Ok(stats) => {
                        view.storage_status = Some((
                            t!(
                                "settings.storage.ditto_import_ok",
                                imported = stats.imported_items,
                                groups = stats.groups_created,
                                skipped = stats.skipped_duplicates
                            )
                            .to_string(),
                            false,
                        ));
                        view.refresh_tab_metrics(SettingsTab::StorageBackup);
                        view.runtime
                            .notify_ui(crate::state::UiEvent::HistoryUpdated);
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
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                t!("settings.storage.ditto_choose_prompt").to_string(),
            )),
        });
        cx.spawn(async move |this, cx| {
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

    /// Renders Storage Breakdown, retention policy, data directory, Ditto migration, and `.cbx` archive settings.
    pub(super) fn render_storage_backup(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let count = self.cached_total_count;
        let usage = self.cached_storage_usage;
        let rt_prune = Rc::clone(&self.runtime);
        let rt_reclaim = Rc::clone(&self.runtime);
        let rt_clear = Rc::clone(&self.runtime);
        let retention = cfg.retention.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(section_header(
                &t!("settings.storage.total_usage"),
                Some(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.accent_text)
                        .child(format!(
                            "{} · {}",
                            format_bytes(usage.total_bytes()),
                            t!("search.count_items", count = count)
                        ))
                        .into_any_element(),
                ),
                glass,
            ))
            .child(self.render_retention_cells(cfg, glass, cx))
            .child(render_storage_usage_card(usage, palette, glass))
            .child(section_header(
                &t!("settings.storage.retention_title"),
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(secondary_pill(
                            "settings-prune-now",
                            t!("settings.storage.prune_now").to_string(),
                            21.0,
                            false,
                            glass,
                            cx.listener(move |this, _, _, cx| {
                                let removed =
                                    rt_prune.service.prune_retention(&retention).unwrap_or(0);
                                let _ = rt_prune.service.reclaim_disk_space();
                                this.storage_status = Some((
                                    t!("settings.storage.pruned_msg", count = removed).to_string(),
                                    false,
                                ));
                                this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                rt_prune.notify_ui(crate::state::UiEvent::HistoryUpdated);
                                cx.notify();
                            }),
                        ))
                        .child(secondary_pill(
                            "settings-reclaim-disk-space",
                            t!("settings.storage.reclaim_space").to_string(),
                            21.0,
                            true,
                            glass,
                            cx.listener(move |this, _, _, cx| {
                                match rt_reclaim.service.reclaim_disk_space() {
                                    Ok(()) => {
                                        this.storage_status = Some((
                                            t!("settings.storage.reclaim_done_msg").to_string(),
                                            false,
                                        ));
                                    }
                                    Err(err) => {
                                        this.storage_status = Some((
                                            t!(
                                                "settings.storage.reclaim_err_msg",
                                                error = err.to_string()
                                            )
                                            .to_string(),
                                            true,
                                        ));
                                    }
                                }
                                this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                cx.notify();
                            }),
                        ))
                        .child(
                            div()
                                .id("settings-clear-unpinned")
                                .cursor_pointer()
                                .h(px(21.0))
                                .px(px(9.0))
                                .rounded_full()
                                .bg(glass.close_btn_bg)
                                .hover(|s| s.bg(glass.close_btn_hover_bg))
                                .flex()
                                .items_center()
                                .text_size(px(10.0))
                                .line_height(px(13.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.danger_text)
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        let removed =
                                            rt_clear.service.clear_unpinned().unwrap_or(0);
                                        let _ = rt_clear.service.reclaim_disk_space();
                                        this.storage_status = Some((
                                            t!(
                                                "settings.storage.clear_unpinned_msg",
                                                count = removed
                                            )
                                            .to_string(),
                                            false,
                                        ));
                                        this.refresh_tab_metrics(SettingsTab::StorageBackup);
                                        rt_clear.notify_ui(crate::state::UiEvent::HistoryUpdated);
                                        cx.notify();
                                    }
                                }))
                                .child(t!("settings.storage.clear_unpinned_btn").to_string()),
                        )
                        .into_any_element(),
                ),
                glass,
            ))
            .child(self.render_data_dir_card(glass, cx))
            .child(self.render_ditto_migration_card(glass, cx))
            .child(self.render_cbx_archive_card(glass, cx))
            .when_some(self.storage_status.clone(), |el, (msg, is_err)| {
                el.child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_err {
                            glass.danger_text
                        } else {
                            glass.status_green_text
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
        glass: &GlassTokens,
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
                &t!("settings.storage.keep_days_label"),
                &if cfg.retention.max_days == 0 {
                    t!("settings.storage.keep_days_never").to_string()
                } else {
                    t!(
                        "settings.storage.keep_days_val",
                        days = cfg.retention.max_days
                    )
                    .to_string()
                },
                cfg.retention.max_days == 0,
                glass,
                cx.listener(move |_, _, _, cx| {
                    rt_days.update_config(|c| {
                        c.retention.max_days = next_cycle(KEEP_DAYS_OPTIONS, c.retention.max_days);
                    });
                    cx.notify();
                }),
            ))
            .child(retention_selector_cell(
                "ret-items",
                &t!("settings.storage.max_items_label"),
                &if cfg.retention.max_items == 0 {
                    t!("settings.storage.max_items_unlimited").to_string()
                } else {
                    t!(
                        "settings.storage.max_items_val",
                        items = format_thousands(cfg.retention.max_items)
                    )
                    .to_string()
                },
                cfg.retention.max_items == 0,
                glass,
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
                &t!("settings.storage.max_size_label"),
                &t!("settings.storage.max_size_val", mb = current_mb),
                false,
                glass,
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

    fn render_data_dir_card(&self, glass: &GlassTokens, cx: &mut Context<'_, Self>) -> AnyElement {
        let data_dir_str = self.runtime.data_dir().to_string_lossy().into_owned();
        let dir_for_open = data_dir_str.clone();
        let dir_for_copy = data_dir_str.clone();
        let rt_copy = Rc::clone(&self.runtime);

        soft_group(8.5, 13.0, 0.0, glass)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.text_strong)
                                    .child(t!("settings.storage.data_dir_title").to_string()),
                            )
                            .child(
                                div()
                                    .font_family(mono_font_family())
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(data_dir_str),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(secondary_pill(
                                "settings-copy-data-dir",
                                t!("settings.storage.copy_path_btn").to_string(),
                                22.0,
                                false,
                                glass,
                                cx.listener(move |this, _, _, cx| {
                                    let payload = ClipboardPayload::Text {
                                        plain: dir_for_copy.clone(),
                                    };
                                    let _ = PlatformBridge::write_clipboard(
                                        rt_copy.platform.as_ref(),
                                        &payload,
                                    );
                                    this.storage_status = Some((
                                        t!("settings.storage.path_copied_msg").to_string(),
                                        false,
                                    ));
                                    cx.notify();
                                }),
                            ))
                            .child(secondary_pill(
                                "settings-open-data-dir",
                                t!("settings.storage.open_dir_short").to_string(),
                                22.0,
                                true,
                                glass,
                                cx.listener(move |this, _, _, cx| {
                                    if let Err(err) = reveal_file_in_os(&dir_for_open) {
                                        this.storage_status = Some((
                                            t!(
                                                "settings.storage.open_dir_err",
                                                error = err.to_string()
                                            )
                                            .to_string(),
                                            true,
                                        ));
                                        cx.notify();
                                    }
                                }),
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_ditto_migration_card(
        &self,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let detected_ditto = self.cached_ditto_path.clone();
        let is_importing = self.ditto_importing;

        soft_group(9.5, 13.0, 7.0, glass)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(1.5))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.text_strong)
                            .child(t!("settings.storage.ditto_title").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .truncate()
                            .child(t!("settings.storage.ditto_sub").to_string()),
                    ),
            )
            .when_some(detected_ditto.as_ref(), |el, path| {
                el.child(
                    div()
                        .w_full()
                        .min_h(px(22.0))
                        .px(px(10.0))
                        .py(px(4.5))
                        .rounded_full()
                        .bg(glass.status_green_bg)
                        .border(px(0.75))
                        .border_color(glass.status_green_border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .size(px(6.0))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(glass.status_green_dot),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .font_weight(ui_weight_bold())
                                .text_color(glass.status_green_text)
                                .truncate()
                                .child(
                                    t!(
                                        "settings.storage.ditto_detected_hint",
                                        path = path.to_string_lossy()
                                    )
                                    .to_string(),
                                ),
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
                        row.child(div().flex_1().min_w_0().child(primary_cta_pill(
                            "settings-ditto-quick-import",
                            t!("settings.storage.ditto_quick_import_btn").to_string(),
                            28.0,
                            is_importing,
                            glass,
                            cx.listener(move |this, _, _, cx| {
                                this.run_ditto_import(path.clone(), cx);
                            }),
                        )))
                    })
                    .child(div().flex_1().min_w_0().child(secondary_pill(
                        "settings-ditto-choose-import",
                        t!("settings.storage.ditto_choose_btn").to_string(),
                        28.0,
                        false,
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            if !is_importing {
                                this.open_ditto_import_picker(cx);
                            }
                        }),
                    ))),
            )
            .into_any_element()
    }

    fn render_cbx_archive_card(
        &self,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(9.5, 13.0, 7.0, glass)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.text_strong)
                            .child(t!("settings.storage.cbx_title").to_string()),
                    )
                    .child(
                        div()
                            .id("cbx-pass-toggle")
                            .cursor_pointer()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if self.cbx_pass_expanded {
                                glass.accent_text
                            } else {
                                glass.text_muted
                            })
                            .hover(|s| s.text_color(glass.accent_text))
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !was_blind_drag_consumed() {
                                    this.cbx_pass_expanded = !this.cbx_pass_expanded;
                                    if this.cbx_pass_expanded {
                                        let fh = this.cbx_pass_input.read(cx).focus_handle(cx);
                                        window.focus(&fh, cx);
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(t!("settings.storage.cbx_pass_protected").to_string()),
                    ),
            )
            .when(self.cbx_pass_expanded, |el| {
                el.child(
                    pill_input_well(28.0, glass).w_full().child(input_shield(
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
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().flex_1().min_w_0().child(primary_cta_pill(
                        "settings-cbx-export",
                        t!("settings.storage.cbx_export").to_string(),
                        28.0,
                        false,
                        glass,
                        cx.listener(|this, _, _, cx| {
                            this.open_cbx_export_picker(cx);
                        }),
                    )))
                    .child(div().flex_1().min_w_0().child(secondary_pill(
                        "settings-cbx-import",
                        t!("settings.storage.cbx_import").to_string(),
                        28.0,
                        false,
                        glass,
                        cx.listener(|this, _, _, cx| {
                            this.open_cbx_import_picker(cx);
                        }),
                    ))),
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
    palette: &ThemePalette,
    glass: &GlassTokens,
) -> AnyElement {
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
        .rounded_full()
        .bg(glass.recessed_track_bg)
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
            seg = seg.rounded_full();
        } else if is_first {
            seg = seg.rounded_l(px(999.0));
        } else if is_last {
            seg = seg.rounded_r(px(999.0));
        }
        bar = bar.child(seg);
    }

    soft_group(10.0, 13.0, 8.0, glass)
        .child(bar)
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(14.0))
                .child(storage_legend_dot(
                    palette.accent_blue,
                    &t!(
                        "settings.storage.legend_db",
                        size = format_bytes(usage.db_bytes)
                    ),
                    glass,
                ))
                .child(storage_legend_dot(
                    palette.accent_purple,
                    &t!(
                        "settings.storage.legend_blobs",
                        size = format_bytes(usage.blobs_bytes)
                    ),
                    glass,
                ))
                .child(storage_legend_dot(
                    palette.accent_green,
                    &t!(
                        "settings.storage.legend_thumbs",
                        size = format_bytes(usage.thumbs_bytes)
                    ),
                    glass,
                )),
        )
        .into_any_element()
}

fn storage_legend_dot(color: gpui_kit::Hsla, label: &str, glass: &GlassTokens) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(div().size(px(6.0)).rounded_full().bg(color))
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(13.0))
                .text_color(glass.text_muted)
                .child(label.to_owned()),
        )
        .into_any_element()
}

fn retention_selector_cell(
    id: &'static str,
    label: &str,
    value: &str,
    highlight_green: bool,
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .cursor_pointer()
        .flex_1()
        .min_w_0()
        .min_h(px(48.0))
        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
        .bg(glass.card_bg)
        .border(px(0.75))
        .border_color(glass.hairline_border)
        .hover(|s| s.bg(glass.selected_row_bg))
        .px(px(12.0))
        .py(px(8.0))
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(9.5))
                .line_height(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(glass.text_muted)
                .truncate()
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(11.5))
                .line_height(px(16.0))
                .font_weight(ui_weight_bold())
                .text_color(if highlight_green {
                    glass.status_green_text
                } else {
                    glass.text_strong
                })
                .truncate()
                .child(value.to_owned()),
        )
        .into_any_element()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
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
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");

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
