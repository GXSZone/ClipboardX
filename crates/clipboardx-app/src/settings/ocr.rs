use std::rc::Rc;

use clipboardx_model::AppConfig;
use clipboardx_ocr::InstalledOcrPlugin;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, FontWeight, MouseButton, PathPromptOptions, SharedString, div, px,
};
use rust_i18n::t;

use crate::icons::{reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::state::OcrDownloadStatus;
use crate::theme::{GlassTokens, ThemePalette, ui_weight_bold};

use super::SettingsView;
use super::shared::{
    divided_card, primary_cta_pill, secondary_pill, section_header, soft_group,
    status_green_capsule, toggle_switch,
};

impl SettingsView {
    pub(super) fn open_ocr_zip_picker(&mut self, cx: &mut Context<'_, Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::from(
                t!("settings.ocr.choose_zip_prompt").to_string(),
            )),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |view, cx| {
                    let path_str = path.to_string_lossy();
                    match view.runtime.install_ocr_plugin(&path_str, None) {
                        Ok(p) => {
                            view.ocr_status = Some(
                                t!(
                                    "settings.ocr.installed_ok",
                                    name = p.manifest.name,
                                    version = p.manifest.version
                                )
                                .to_string(),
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
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let plugins = self.cached_ocr_plugins.clone();
        let dl_status = self.runtime.ocr_download_status();
        let mut engine_rows = vec![self.render_native_ocr_row(cfg, palette, glass, cx)];

        if plugins.is_empty() {
            engine_rows.push(self.render_rapid_download_row(&dl_status, glass, cx));
        } else {
            for (idx, plugin) in plugins.into_iter().enumerate() {
                engine_rows.push(self.render_installed_plugin_row(idx, plugin, cfg, glass, cx));
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(section_header(
                &t!("settings.ocr.engine_section"),
                None,
                glass,
            ))
            .child(divided_card(engine_rows, glass))
            .child(section_header(
                &t!("settings.ocr.local_pack_section"),
                None,
                glass,
            ))
            .child(self.render_offline_zip_card(glass, cx))
            .child(status_green_capsule(
                t!("settings.ocr.offline_banner").to_string(),
                None,
                glass,
            ))
            .into_any_element()
    }

    fn render_native_ocr_row(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_ocr = Rc::clone(&self.runtime);
        let rt_native = Rc::clone(&self.runtime);
        // LESSONS #5: Always consume live backend capability probes, never fake readiness.
        let native_badge_name = self.runtime.native_ocr_short_name();
        let native_available = self.runtime.native_ocr_available();
        let using_native = cfg.active_ocr_plugin.is_none();
        let (status_color, status_text) = if native_available {
            (
                glass.status_green_text,
                t!("settings.ocr.native_ready_badge", name = native_badge_name).to_string(),
            )
        } else {
            (
                palette.accent_amber,
                t!("settings.ocr.native_unavailable_badge").to_string(),
            )
        };
        let subtitle = if native_available {
            t!("settings.ocr.auto_native_sub").to_string()
        } else {
            t!("settings.ocr.auto_native_unavailable_sub").to_string()
        };

        div()
            .w_full()
            .px(px(13.0))
            .py(px(10.0))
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
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_body)
                            .child(t!("settings.ocr.auto_native").to_string()),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .truncate()
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(14.0))
                            .font_weight(ui_weight_bold())
                            .text_color(status_color)
                            .child(status_text),
                    )
                    .when(!using_native && native_available, |el| {
                        el.child(secondary_pill(
                            "ocr-use-native-btn",
                            t!("settings.ocr.use_native").to_string(),
                            22.0,
                            true,
                            glass,
                            cx.listener(move |_, _, _, cx| {
                                rt_native.update_config(|c| {
                                    c.active_ocr_plugin = None;
                                });
                                cx.notify();
                            }),
                        ))
                    })
                    .child(toggle_switch(
                        "toggle-auto-ocr",
                        cfg.auto_ocr_native,
                        self.toggle_motion("toggle-auto-ocr", cfg.auto_ocr_native),
                        glass,
                        cx.listener(move |this, _, _, cx| {
                            let updated = rt_ocr.update_config(|c| {
                                c.auto_ocr_native = !c.auto_ocr_native;
                            });
                            this.trigger_toggle_motion("toggle-auto-ocr", updated.auto_ocr_native);
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_rapid_download_row(
        &self,
        dl_status: &OcrDownloadStatus,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_dl = Rc::clone(&self.runtime);
        let (btn_label, is_busy) = match dl_status {
            OcrDownloadStatus::Idle => (t!("settings.ocr.download_load_btn").to_string(), false),
            OcrDownloadStatus::Downloading {
                stage,
                downloaded_bytes,
                total_bytes,
            } => {
                let label = if stage == "connecting" {
                    t!("settings.ocr.connecting_btn").to_string()
                } else if stage == "verifying" || stage == "extracting" {
                    t!("settings.ocr.verifying_btn").to_string()
                } else if let Some(pct) = ocr_download_percent(*downloaded_bytes, *total_bytes) {
                    t!("settings.ocr.downloading_btn", pct = pct).to_string()
                } else {
                    t!("settings.ocr.connecting_btn").to_string()
                };
                (label, true)
            }
            OcrDownloadStatus::Error(_) => {
                (t!("settings.ocr.retry_download_btn").to_string(), false)
            }
        };

        let auto_download_supported = self.runtime.supports_automatic_rapidocr_download();
        let rapid_subtitle = if auto_download_supported {
            format!(
                "{} · {}",
                t!("settings.ocr.rapid_meta"),
                t!("settings.ocr.rapid_sub")
            )
        } else {
            t!("settings.ocr.rapid_manual_import_hint").to_string()
        };

        let mut container = div()
            .w_full()
            .px(px(13.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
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
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_body)
                                    .child(t!("settings.ocr.rapid_title").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(rapid_subtitle),
                            ),
                    )
                    .child(if auto_download_supported {
                        primary_cta_pill(
                            "ocr-download-primary-btn",
                            btn_label,
                            25.0,
                            is_busy,
                            glass,
                            cx.listener(move |this, _, _, cx| {
                                this.ocr_status = None;
                                rt_dl.download_rapidocr_async();
                                cx.notify();
                            }),
                        )
                    } else {
                        div()
                            .flex_shrink_0()
                            .h(px(25.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(glass.close_btn_bg)
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_muted)
                            .child(t!("settings.ocr.rapid_windows_only_badge").to_string())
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
            container = container.child(
                div()
                    .w_full()
                    .h(px(5.0))
                    .rounded_full()
                    .bg(glass.recessed_track_bg)
                    .overflow_hidden()
                    .child(
                        div()
                            .w(gpui_kit::relative(ratio))
                            .min_w(px(6.0))
                            .h_full()
                            .rounded_full()
                            .bg(glass.accent_primary),
                    ),
            );
        } else if let OcrDownloadStatus::Error(err_msg) = dl_status {
            container = container.child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .text_color(glass.danger_text)
                    .truncate()
                    .child(err_msg.clone()),
            );
        } else if let Some(msg) = &self.ocr_status {
            container = container.child(
                div()
                    .text_size(px(10.0))
                    .line_height(px(13.0))
                    .text_color(glass.text_muted)
                    .truncate()
                    .child(msg.clone()),
            );
        }

        container.into_any_element()
    }

    fn render_installed_plugin_row(
        &self,
        idx: usize,
        plugin: InstalledOcrPlugin,
        cfg: &AppConfig,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let id_activate = plugin.manifest.id.clone();
        let id_remove = plugin.manifest.id.clone();
        let active = cfg.active_ocr_plugin.as_deref() == Some(plugin.manifest.id.as_str());
        let rt_act = Rc::clone(&self.runtime);
        let rt_rem = Rc::clone(&self.runtime);

        div()
            .w_full()
            .px(px(13.0))
            .py(px(10.0))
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
                    .gap(px(1.5))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .line_height(px(16.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_body)
                            .truncate()
                            .child(format!(
                                "{} v{}",
                                plugin.manifest.name, plugin.manifest.version
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .truncate()
                            .child(if plugin.manifest.description.is_empty() {
                                t!("settings.ocr.rapid_sub").to_string()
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
                            .h(px(24.0))
                            .px(px(10.0))
                            .rounded_full()
                            .bg(if active {
                                glass.status_green_bg
                            } else {
                                glass.accent_soft_bg
                            })
                            .border(px(0.75))
                            .border_color(if active {
                                glass.status_green_border
                            } else {
                                glass.accent_soft_border
                            })
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .font_weight(ui_weight_bold())
                            .text_color(if active {
                                glass.status_green_text
                            } else {
                                glass.accent_text
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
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
                                t!("settings.ocr.enabled_badge").to_string()
                            } else {
                                t!("settings.ocr.activate_btn").to_string()
                            }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("ocr-del-{idx}")))
                            .cursor_pointer()
                            .h(px(24.0))
                            .px(px(9.0))
                            .rounded_full()
                            .bg(glass.close_btn_bg)
                            .hover(|s| s.bg(glass.close_btn_hover_bg))
                            .flex()
                            .items_center()
                            .text_size(px(10.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.danger_text)
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
                            })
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
                            .child(t!("settings.ocr.uninstall_btn").to_string()),
                    ),
            )
            .into_any_element()
    }

    fn render_offline_zip_card(
        &self,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(11.0, 13.0, 0.0, glass)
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
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_body)
                                    .child(t!("settings.ocr.import_card_title").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(t!("settings.ocr.import_card_sub").to_string()),
                            ),
                    )
                    .child(secondary_pill(
                        "ocr-import-zip-btn",
                        t!("settings.ocr.import_btn").to_string(),
                        25.0,
                        false,
                        glass,
                        cx.listener(|this, _, _, cx| {
                            this.open_ocr_zip_picker(cx);
                        }),
                    )),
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
