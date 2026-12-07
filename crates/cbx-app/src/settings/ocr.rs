//! Native OS OCR engine status, one-click signed RapidOCR plugin download,
//! installed plugin activation/removal, and offline ZIP package import settings.

use std::rc::Rc;

use cbx_model::AppConfig;
use cbx_ocr::InstalledOcrPlugin;
use cbx_ui_primitives::{ThemePalette, was_blind_drag_consumed};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, PathPromptOptions, SharedString, div, px};

use crate::runtime::OcrDownloadStatus;

use super::SettingsView;
use super::shared::{section_header, soft_group, toggle_switch};

impl SettingsView {
    pub(super) fn open_ocr_zip_picker(&mut self, cx: &mut Context<'_, Self>) {
        let modal_guard = self.runtime.enter_modal_dialog();
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                crate::t!("settings.ocr.choose_zip_prompt").into_owned(),
            )),
        });
        cx.spawn(async move |this, cx| {
            let _modal_guard = modal_guard;
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| {
                    let path_str = path.to_string_lossy();
                    match view.runtime.install_ocr_plugin(&path_str, None) {
                        Ok(p) => {
                            view.ocr_status = Some(
                                crate::t!(
                                    "settings.ocr.installed_ok",
                                    name = p.manifest.name,
                                    version = p.manifest.version
                                )
                                .into_owned(),
                            );
                            view.cached_ocr_plugins = view.runtime.list_ocr_plugins();
                        }
                        Err(err) => {
                            view.ocr_status = Some(err.to_string());
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Renders OCR Engine and offline plugin management settings.
    pub(super) fn render_ocr_plugins(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let plugins = self.cached_ocr_plugins.clone();
        let dl_status = self.runtime.ocr_download_status();
        let mut engine_group = soft_group(12.0, 14.0, 12.0, palette)
            .child(self.render_native_ocr_row(cfg, palette, cx));

        if plugins.is_empty() {
            engine_group = self.append_rapid_download_rows(engine_group, &dl_status, palette, cx);
        } else {
            for (idx, plugin) in plugins.into_iter().enumerate() {
                engine_group = engine_group
                    .child(self.render_installed_plugin_row(idx, plugin, cfg, palette, cx));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(section_header("识别引擎", None, palette))
            .child(engine_group)
            .child(section_header("本地离线包", None, palette))
            .child(self.render_offline_zip_card(palette, cx))
            .child(
                div()
                    .pt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .size(px(6.0))
                            .rounded(px(999.0))
                            .bg(palette.accent_green),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .text_color(palette.text_muted)
                            .child("全程纯离线本地识别，零云端上传"),
                    ),
            )
            .into_any_element()
    }

    fn render_native_ocr_row(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_ocr = Rc::clone(&self.runtime);
        let rt_native = Rc::clone(&self.runtime);
        let native_badge_name = self.runtime.native_ocr_short_name();
        let native_available = self.runtime.native_ocr_available();
        let using_native = cfg.active_ocr_plugin.is_none();
        let (status_color, status_text) = if native_available {
            (
                palette.accent_green,
                crate::t!("settings.ocr.native_ready_badge", name = native_badge_name).into_owned(),
            )
        } else {
            (
                palette.accent_amber,
                crate::t!("settings.ocr.native_unavailable_badge").into_owned(),
            )
        };
        let subtitle = if native_available {
            crate::t!("settings.ocr.auto_native_sub").into_owned()
        } else {
            crate::t!("settings.ocr.auto_native_unavailable_sub").into_owned()
        };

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
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .child(crate::t!("settings.ocr.auto_native").into_owned()),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_color)
                            .child(status_text),
                    )
                    .when(!using_native && native_available, |el| {
                        el.child(
                            div()
                                .id("ocr-use-native-btn")
                                .cursor_pointer()
                                .text_size(px(10.0))
                                .text_color(palette.accent_blue)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        rt_native.update_config(|c| {
                                            c.active_ocr_plugin = None;
                                        });
                                        cx.notify();
                                    }
                                }))
                                .child(crate::t!("settings.ocr.use_native").into_owned()),
                        )
                    })
                    .child(toggle_switch(
                        "toggle-auto-ocr",
                        cfg.auto_ocr_native,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_ocr.update_config(|c| c.auto_ocr_native = !c.auto_ocr_native);
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn append_rapid_download_rows(
        &self,
        mut group: gpui_kit::Div,
        dl_status: &OcrDownloadStatus,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> gpui_kit::Div {
        let rt_dl = Rc::clone(&self.runtime);
        let (btn_bg, btn_fg, btn_label, is_busy) = match dl_status {
            OcrDownloadStatus::Idle => (
                palette.accent_blue,
                palette.accent_on_primary,
                crate::t!("settings.ocr.download_load_btn").into_owned(),
                false,
            ),
            OcrDownloadStatus::Downloading {
                stage,
                downloaded_bytes,
                total_bytes,
            } => {
                let label = if stage == "connecting" {
                    crate::t!("settings.ocr.connecting_btn").into_owned()
                } else if stage == "verifying" || stage == "extracting" {
                    crate::t!("settings.ocr.verifying_btn").into_owned()
                } else if let Some(pct) = ocr_download_percent(*downloaded_bytes, *total_bytes) {
                    crate::t!("settings.ocr.downloading_btn", pct = pct).into_owned()
                } else {
                    crate::t!("settings.ocr.connecting_btn").into_owned()
                };
                (palette.bg_selected, palette.accent_blue, label, true)
            }
            OcrDownloadStatus::Error(_) => (
                palette.accent_blue,
                palette.accent_on_primary,
                crate::t!("settings.ocr.retry_download_btn").into_owned(),
                false,
            ),
        };

        let auto_download_supported = self.runtime.supports_automatic_rapidocr_download();
        let rapid_subtitle = if auto_download_supported {
            format!(
                "{} · {}",
                crate::t!("settings.ocr.rapid_meta"),
                crate::t!("settings.ocr.rapid_sub")
            )
        } else {
            crate::t!("settings.ocr.rapid_manual_import_hint").into_owned()
        };

        group = group.child(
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
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .line_height(px(16.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .child(crate::t!("settings.ocr.rapid_title").into_owned()),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .line_height(px(14.0))
                                .text_color(palette.text_muted)
                                .truncate()
                                .child(rapid_subtitle),
                        ),
                )
                .child(if auto_download_supported {
                    div()
                        .id("ocr-download-primary-btn")
                        .when(!is_busy, |el| el.cursor_pointer())
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .bg(btn_bg)
                        .text_size(px(11.0))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(btn_fg)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !is_busy && !was_blind_drag_consumed() {
                                this.ocr_status = None;
                                rt_dl.download_rapidocr_async();
                                cx.notify();
                            }
                        }))
                        .child(btn_label)
                        .into_any_element()
                } else {
                    div()
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(7.0))
                        .bg(palette.bg_elevated)
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_muted)
                        .child(crate::t!("settings.ocr.rapid_windows_only_badge").into_owned())
                        .into_any_element()
                }),
        );

        if let OcrDownloadStatus::Downloading {
            downloaded_bytes,
            total_bytes,
            ..
        } = dl_status
        {
            let ratio = ocr_download_bar_ratio(*downloaded_bytes, *total_bytes);
            group = group.child(
                div()
                    .w_full()
                    .h(px(5.0))
                    .rounded(px(999.0))
                    .bg(palette.bg_surface)
                    .overflow_hidden()
                    .child(
                        div()
                            .w(gpui_kit::relative(ratio))
                            .min_w(px(6.0))
                            .h_full()
                            .rounded(px(999.0))
                            .bg(palette.accent_blue),
                    ),
            );
        } else if let OcrDownloadStatus::Error(err_msg) = dl_status {
            group = group.child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .text_color(palette.accent_red)
                    .truncate()
                    .child(err_msg.clone()),
            );
        } else if let Some(msg) = &self.ocr_status {
            group = group.child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(msg.clone()),
            );
        }
        group
    }

    fn render_installed_plugin_row(
        &self,
        idx: usize,
        plugin: InstalledOcrPlugin,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let id_activate = plugin.manifest.id.clone();
        let id_remove = plugin.manifest.id.clone();
        let active = cfg.active_ocr_plugin.as_deref() == Some(plugin.manifest.id.as_str());
        let rt_act = Rc::clone(&self.runtime);
        let rt_rem = Rc::clone(&self.runtime);

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .truncate()
                            .child(format!(
                                "{} v{}",
                                plugin.manifest.name, plugin.manifest.version
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(palette.text_muted)
                            .truncate()
                            .child(if plugin.manifest.description.is_empty() {
                                crate::t!("settings.ocr.rapid_sub").into_owned()
                            } else {
                                plugin.manifest.description
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id(SharedString::from(format!("ocr-use-{idx}")))
                            .cursor_pointer()
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(if active {
                                palette.accent_green_soft
                            } else {
                                palette.bg_selected
                            })
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if active {
                                palette.accent_green
                            } else {
                                palette.accent_blue
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    rt_act.update_config(|c| {
                                        c.active_ocr_plugin = Some(id_activate.clone());
                                    });
                                    cx.notify();
                                }
                            }))
                            .child(if active {
                                crate::t!("settings.ocr.enabled_badge").into_owned()
                            } else {
                                crate::t!("settings.ocr.activate_btn").into_owned()
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("ocr-del-{idx}")))
                            .cursor_pointer()
                            .text_size(px(10.0))
                            .text_color(palette.accent_red)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    rt_rem.clear_ocr_download_error();
                                    if let Err(err) = rt_rem.uninstall_ocr_plugin(&id_remove) {
                                        this.ocr_status = Some(err.to_string());
                                    }
                                    this.cached_ocr_plugins = rt_rem.list_ocr_plugins();
                                    cx.notify();
                                }
                            }))
                            .child(crate::t!("settings.ocr.uninstall_btn").into_owned()),
                    ),
            )
            .into_any_element()
    }

    fn render_offline_zip_card(
        &self,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(12.0, 14.0, 10.0, palette)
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
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(
                                        crate::t!("settings.ocr.import_card_title").into_owned(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(14.0))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(crate::t!("settings.ocr.import_card_sub").into_owned()),
                            ),
                    )
                    .child(
                        div()
                            .id("ocr-import-zip-btn")
                            .cursor_pointer()
                            .flex_shrink_0()
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(7.0))
                            .bg(palette.bg_elevated)
                            .hover(|s| s.bg(palette.bg_hover))
                            .text_size(px(11.0))
                            .line_height(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !was_blind_drag_consumed() {
                                    this.open_ocr_zip_picker(cx);
                                }
                            }))
                            .child(crate::t!("settings.ocr.import_btn").into_owned()),
                    ),
            )
            .into_any_element()
    }
}

fn ocr_download_percent(downloaded_bytes: u64, total_bytes: Option<u64>) -> Option<u32> {
    total_bytes
        .filter(|&v| v > 0)
        .map(|total| ((downloaded_bytes as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as u32)
}

fn ocr_download_bar_ratio(downloaded_bytes: u64, total_bytes: Option<u64>) -> f32 {
    total_bytes
        .filter(|&v| v > 0)
        .map(|total| (downloaded_bytes as f32 / total as f32).clamp(0.06, 1.0))
        .unwrap_or(0.18)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_download_progress_clamps_bounds_and_handles_unknown_total() {
        assert_eq!(ocr_download_percent(50, Some(200)), Some(25));
        assert_eq!(ocr_download_percent(300, Some(200)), Some(100));
        assert_eq!(ocr_download_percent(50, Some(0)), None);
        assert_eq!(ocr_download_percent(50, None), None);

        assert_eq!(ocr_download_bar_ratio(0, Some(100)), 0.06);
        assert_eq!(ocr_download_bar_ratio(50, Some(100)), 0.5);
        assert_eq!(ocr_download_bar_ratio(200, Some(100)), 1.0);
        assert_eq!(ocr_download_bar_ratio(50, None), 0.18);
    }
}
