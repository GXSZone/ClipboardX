//! OCR & Plugins preferences page covering native OS OCR capability probing, automatic
//! asynchronous screenshot recognition, preferred recognition language strategy
//! (`OcrLanguageStrategy`), RapidOCR ONNX offline plugin lifecycle with streaming SHA-256
//! integrity verification, air-gapped archive import, and cross-platform strategy summary.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

use cbx_model::{AppConfig, LayoutSpec, OcrLanguageStrategy};
use cbx_ocr::{InstalledOcrPlugin, validate_plugin_executable};
use cbx_ui_primitives::{ThemePalette, inter_font_family};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, Context, FontWeight, PathPromptOptions, SharedString, div, px};

use crate::platform_bridge::ui_weight_bold;
use crate::runtime::OcrDownloadStatus;

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SegmentedTrackSpec, bento_horizontal_card, bento_subcard,
    bento_switch_card, bi, card_action_btn, sec_head, segmented_track_bar, spx,
};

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
                            let msg = crate::t!(
                                "settings.ocr.installed_ok",
                                name = p.manifest.name,
                                version = p.manifest.version
                            )
                            .into_owned();
                            view.ocr_status = Some(msg.clone());
                            view.cached_ocr_plugins = view.runtime.list_ocr_plugins();
                            view.show_feedback_toast(msg, false, cx);
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            view.ocr_status = Some(msg.clone());
                            view.show_feedback_toast(msg, true, cx);
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Renders the OCR & Plugins settings page.
    pub(super) fn render_ocr_plugins(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = cfg.ui_scale_factor();
        let bold = ui_weight_bold();

        let native_section = self.render_native_ocr_cards(cfg, s, bold, palette, cx);
        let plugins = self.cached_ocr_plugins.clone();
        let dl_status = self.runtime.ocr_download_status();

        let plugin_cards: AnyElement = if plugins.is_empty() {
            self.render_rapid_download_card(&dl_status, s, bold, palette, cx)
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(spx(s, 6.0)))
                .children(plugins.into_iter().enumerate().map(|(idx, plugin)| {
                    self.render_installed_plugin_card(idx, plugin, cfg, s, bold, palette, cx)
                }))
                .into_any_element()
        };

        let offline_strategy_card =
            self.render_offline_import_and_strategy_card(cfg, s, bold, palette, cx);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 6.5)))
            .child(sec_head(
                bi(
                    cfg.locale,
                    "系统原生 OCR（零额外体积 · 真实能力探针）",
                    "System Native OCR (Zero-Footprint Probe)",
                ),
                None,
                s,
                bold,
                palette,
            ))
            .child(native_section)
            .child(sec_head(
                &crate::t!("settings.ocr.plugin_section_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(plugin_cards)
            .when_some(self.ocr_status.clone(), |el, msg| {
                el.child(
                    div()
                        .w_full()
                        .rounded(px(spx(s, 8.0)))
                        .bg(palette.bg_selected)
                        .py(px(spx(s, 5.5)))
                        .px(px(spx(s, 10.0)))
                        .text_size(px(spx(s, 9.2)))
                        .line_height(px(spx(s, 12.5)))
                        .text_color(palette.accent_blue)
                        .truncate()
                        .child(msg),
                )
            })
            .child(sec_head(
                &crate::t!("settings.ocr.platform_strategy_title"),
                None,
                s,
                bold,
                palette,
            ))
            .child(offline_strategy_card)
            .child(
                div()
                    .w_full()
                    .rounded(px(spx(s, 8.0)))
                    .bg(palette.accent_green_soft)
                    .py(px(spx(s, 7.0)))
                    .px(px(spx(s, 10.0)))
                    .text_size(px(spx(s, 9.2)))
                    .line_height(px(spx(s, 13.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_green_ink)
                    .child(format!("● {}", crate::t!("settings.ocr.security_banner"))),
            )
            .into_any_element()
    }

    fn render_native_ocr_cards(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let native_badge_name = self.runtime.native_ocr_short_name();
        let native_available = self.runtime.native_ocr_available();
        let (pill_bg, pill_fg, pill_text) = if native_available {
            (
                palette.accent_green_soft,
                palette.accent_green_ink,
                format!(
                    "● {}",
                    crate::t!("settings.ocr.native_ready_badge", name = native_badge_name)
                ),
            )
        } else {
            (
                palette.accent_amber_soft,
                palette.accent_amber_ink,
                format!("● {}", crate::t!("settings.ocr.native_unavailable_badge")),
            )
        };

        let status_pill = div()
            .rounded(px(spx(s, 6.0)))
            .bg(pill_bg)
            .py(px(spx(s, 3.0)))
            .px(px(spx(s, 8.0)))
            .text_size(px(spx(s, 9.2)))
            .line_height(px(spx(s, 13.0)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pill_fg)
            .child(pill_text)
            .into_any_element();

        let probe_card = bento_horizontal_card(
            bi(cfg.locale, "当前原生引擎状态", "Native Engine Status"),
            None,
            Some(bi(
                cfg.locale,
                "后台异步探测，绝不阻塞主界面帧率",
                "Probed asynchronously off the UI thread",
            )),
            status_pill,
            8.0,
            12.0,
            12.0,
            s,
            bold_weight,
            palette,
        );

        let rt_auto = Rc::clone(&self.runtime);
        let auto_ocr_card = bento_switch_card(
            "toggle-auto-ocr",
            &crate::t!("settings.ocr.auto_native_sub"),
            bi(
                cfg.locale,
                "检索框可直接秒搜历史截图文字",
                "Instantly search recognized screenshot text",
            ),
            cfg.auto_ocr_native,
            false,
            s,
            bold_weight,
            palette,
            cx.listener(move |_, _, _, cx| {
                rt_auto.update_config(|c| c.auto_ocr_native = !c.auto_ocr_native);
                cx.notify();
            }),
        );

        let lang_spec = SegmentedTrackSpec {
            pill_pad_y: 3.0,
            pill_pad_x: 8.0,
            font_px: 9.2,
            ..SegmentedTrackSpec::settings_compact(s)
        };
        let lang_items: Vec<(String, bool, SegmentClickHandler)> = OcrLanguageStrategy::ALL
            .iter()
            .copied()
            .map(|strategy| {
                let rt = Rc::clone(&self.runtime);
                (
                    crate::t!(strategy.i18n_key()).into_owned(),
                    cfg.ocr_language_strategy == strategy,
                    Rc::new(cx.listener(move |_, _, _, cx| {
                        rt.update_config(|c| c.ocr_language_strategy = strategy);
                        cx.notify();
                    })) as SegmentClickHandler,
                )
            })
            .collect();
        let lang_card = bento_horizontal_card(
            &crate::t!("settings.ocr.lang_strategy_title"),
            None,
            None,
            segmented_track_bar(
                "ocr-lang-strategy-seg",
                lang_spec,
                bold_weight,
                lang_items,
                palette,
            ),
            8.0,
            12.0,
            12.0,
            s,
            bold_weight,
            palette,
        );

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(spx(s, 6.0)))
            .child(probe_card)
            .child(auto_ocr_card)
            .child(lang_card)
            .into_any_element()
    }

    fn render_rapid_download_card(
        &self,
        dl_status: &OcrDownloadStatus,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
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

        let mut card = bento_subcard(
            10.0,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(spx(s, 10.0)))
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
                                .child(crate::t!("settings.ocr.rapid_title").into_owned()),
                        )
                        .child(
                            div()
                                .text_size(px(spx(s, 9.0)))
                                .line_height(px(spx(s, 12.5)))
                                .text_color(palette.text_muted)
                                .truncate()
                                .child(rapid_subtitle),
                        ),
                )
                .child(if auto_download_supported {
                    card_action_btn(
                        "ocr-download-primary-btn",
                        &btn_label,
                        26.0,
                        11.0,
                        9.5,
                        btn_bg,
                        btn_fg,
                        bold_weight,
                        is_busy,
                        false,
                        s,
                        cx.listener(move |this, _, _, cx| {
                            this.ocr_status = None;
                            rt_dl.download_rapidocr_async();
                            cx.notify();
                        }),
                    )
                } else {
                    div()
                        .flex_shrink_0()
                        .rounded(px(spx(s, 6.0)))
                        .bg(palette.bg_control_secondary)
                        .py(px(spx(s, 3.5)))
                        .px(px(spx(s, 9.0)))
                        .text_size(px(spx(s, 9.0)))
                        .line_height(px(spx(s, 12.0)))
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
            card = card.child(
                div()
                    .w_full()
                    .h(px(spx(s, 5.0)))
                    .rounded(px(999.0))
                    .bg(palette.bg_surface)
                    .overflow_hidden()
                    .child(
                        div()
                            .w(gpui_kit::relative(ratio))
                            .min_w(px(spx(s, 6.0)))
                            .h_full()
                            .rounded(px(999.0))
                            .bg(palette.accent_blue),
                    ),
            );
        } else if let OcrDownloadStatus::Error(err_msg) = dl_status {
            card = card.child(
                div()
                    .text_size(px(spx(s, 9.2)))
                    .line_height(px(spx(s, 12.5)))
                    .text_color(palette.accent_red)
                    .truncate()
                    .child(err_msg.clone()),
            );
        }

        card.into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "plugin card binds index, installed plugin descriptor, config, scale, weight, palette, and view context"
    )]
    fn render_installed_plugin_card(
        &self,
        idx: usize,
        plugin: InstalledOcrPlugin,
        cfg: &AppConfig,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        let plugin_id = plugin.manifest.id.clone();
        let active = cfg.active_ocr_plugin.as_deref() == Some(plugin_id.as_str());
        let desc = if plugin.manifest.description.is_empty() {
            format!(
                "v{} · {}",
                plugin.manifest.version,
                crate::t!("settings.ocr.rapid_sub")
            )
        } else {
            format!(
                "v{} · {}",
                plugin.manifest.version, plugin.manifest.description
            )
        };

        let status_badge = div()
            .rounded(px(spx(s, 5.0)))
            .bg(if active {
                palette.accent_blue_soft
            } else {
                palette.bg_control_secondary
            })
            .py(px(spx(s, 2.5)))
            .px(px(spx(s, 7.0)))
            .text_size(px(spx(s, 9.0)))
            .line_height(px(spx(s, 12.5)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if active {
                palette.accent_blue
            } else {
                palette.text_muted
            })
            .child(if active {
                crate::t!("settings.ocr.enabled_badge").into_owned()
            } else {
                bi(cfg.locale, "已安装", "Installed").to_owned()
            })
            .into_any_element();

        let rt_switch = Rc::clone(&self.runtime);
        let id_switch = plugin_id.clone();
        let switch_label = if active {
            crate::t!("settings.ocr.use_native").into_owned()
        } else {
            crate::t!("settings.ocr.activate_btn").into_owned()
        };

        let plugin_for_verify = plugin.clone();
        let rt_rem = Rc::clone(&self.runtime);
        let id_remove = plugin_id;

        bento_subcard(
            10.0,
            12.0,
            8.0,
            LayoutSpec::SETTINGS_CARD_RADIUS,
            s,
            palette,
        )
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
                                .child(plugin.manifest.name.clone()),
                        )
                        .child(
                            div()
                                .text_size(px(spx(s, 9.0)))
                                .line_height(px(spx(s, 12.5)))
                                .text_color(palette.text_muted)
                                .truncate()
                                .child(desc),
                        ),
                )
                .child(status_badge),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 6.0)))
                .child(card_action_btn(
                    SharedString::from(format!("ocr-toggle-plugin-{idx}")),
                    &switch_label,
                    26.0,
                    10.0,
                    9.5,
                    if active {
                        palette.bg_control_secondary
                    } else {
                        palette.accent_blue_soft
                    },
                    if active {
                        palette.text_secondary
                    } else {
                        palette.accent_blue
                    },
                    if active {
                        FontWeight::MEDIUM
                    } else {
                        bold_weight
                    },
                    false,
                    false,
                    s,
                    cx.listener(move |_, _, _, cx| {
                        let target_id = id_switch.clone();
                        rt_switch.update_config(|c| {
                            if active {
                                c.active_ocr_plugin = None;
                            } else {
                                c.active_ocr_plugin = Some(target_id);
                            }
                        });
                        cx.notify();
                    }),
                ))
                .child(card_action_btn(
                    SharedString::from(format!("ocr-verify-sha256-{idx}")),
                    &crate::t!("settings.ocr.verify_sha256_btn"),
                    26.0,
                    10.0,
                    9.5,
                    palette.bg_control_secondary,
                    palette.text_secondary,
                    FontWeight::MEDIUM,
                    false,
                    false,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        match verify_installed_plugin_sha256(&plugin_for_verify) {
                            Ok(digest) => {
                                let short = digest.get(..12).unwrap_or(&digest);
                                let msg = format!(
                                    "{} ({short}…)",
                                    crate::t!("settings.ocr.sha256_verified_ok")
                                );
                                this.ocr_status = Some(msg.clone());
                                this.show_feedback_toast(msg, false, cx);
                            }
                            Err(err) => {
                                this.ocr_status = Some(err.clone());
                                this.show_feedback_toast(err, true, cx);
                            }
                        }
                    }),
                ))
                .child(div().flex_1())
                .child(card_action_btn(
                    SharedString::from(format!("ocr-uninstall-plugin-{idx}")),
                    &crate::t!("settings.ocr.uninstall_btn"),
                    26.0,
                    10.0,
                    9.5,
                    palette.accent_red_soft,
                    palette.accent_red,
                    FontWeight::MEDIUM,
                    false,
                    false,
                    s,
                    cx.listener(move |this, _, _, cx| {
                        rt_rem.clear_ocr_download_error();
                        if let Err(err) = rt_rem.uninstall_ocr_plugin(&id_remove) {
                            this.ocr_status = Some(err.to_string());
                        } else {
                            this.ocr_status = None;
                        }
                        this.cached_ocr_plugins = rt_rem.list_ocr_plugins();
                        cx.notify();
                    }),
                )),
        )
        .into_any_element()
    }

    fn render_offline_import_and_strategy_card(
        &self,
        cfg: &AppConfig,
        ui_scale: f32,
        bold_weight: FontWeight,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let s = ui_scale;
        bento_subcard(9.0, 12.0, 7.0, LayoutSpec::SETTINGS_CARD_RADIUS, s, palette)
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
                            .gap(px(spx(s, 1.0)))
                            .child(
                                div()
                                    .text_size(px(spx(s, 10.5)))
                                    .line_height(px(spx(s, 14.0)))
                                    .font_weight(bold_weight)
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(
                                        crate::t!("settings.ocr.import_card_title").into_owned(),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(spx(s, 9.0)))
                                    .line_height(px(spx(s, 12.5)))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(crate::t!("settings.ocr.import_card_sub").into_owned()),
                            ),
                    )
                    .child(card_action_btn(
                        "ocr-import-zip-btn",
                        &crate::t!("settings.ocr.import_btn"),
                        25.0,
                        10.0,
                        9.5,
                        palette.accent_blue_soft,
                        palette.accent_blue,
                        bold_weight,
                        false,
                        false,
                        s,
                        cx.listener(|this, _, _, cx| {
                            this.open_ocr_zip_picker(cx);
                        }),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_stretch()
                    .gap(px(spx(s, 6.0)))
                    .child(platform_strategy_tile(
                        "Windows",
                        bi(
                            cfg.locale,
                            "WinRT 原生 / RapidOCR",
                            "WinRT Native / RapidOCR",
                        ),
                        s,
                        palette,
                    ))
                    .child(platform_strategy_tile(
                        "macOS",
                        bi(cfg.locale, "Apple Vision 原生", "Apple Vision Native"),
                        s,
                        palette,
                    ))
                    .child(platform_strategy_tile(
                        "Linux",
                        "RapidOCR / Tesseract",
                        s,
                        palette,
                    )),
            )
            .into_any_element()
    }
}

fn platform_strategy_tile(
    os_name: &str,
    strategy_text: &str,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .rounded(px(spx(ui_scale, 7.0)))
        .bg(palette.bg_surface)
        .py(px(spx(ui_scale, 5.0)))
        .px(px(spx(ui_scale, 8.0)))
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, 1.0)))
        .child(
            div()
                .font_family(inter_font_family())
                .text_size(px(spx(ui_scale, 8.5)))
                .line_height(px(spx(ui_scale, 11.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.text_placeholder)
                .child(os_name.to_owned()),
        )
        .child(
            div()
                .text_size(px(spx(ui_scale, 9.0)))
                .line_height(px(spx(ui_scale, 12.0)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_secondary)
                .truncate()
                .child(strategy_text.to_owned()),
        )
        .into_any_element()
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

/// Validates sandbox confinement of an installed OCR plugin executable and computes its
/// streaming RFC 6234 SHA-256 digest in pure safe Rust.
fn verify_installed_plugin_sha256(plugin: &InstalledOcrPlugin) -> Result<String, String> {
    let exe_path = validate_plugin_executable(&plugin.install_dir, &plugin.manifest.executable)
        .map_err(|err| err.to_string())?;
    compute_file_sha256_hex(&exe_path)
}

fn compute_file_sha256_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut hasher = StreamingSha256::new();
    let mut buf = [0_u8; 8192];
    let mut total_read = 0_u64;
    loop {
        let n = file.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        total_read = total_read.saturating_add(n as u64);
        hasher.update(&buf[..n]);
    }
    if total_read == 0 {
        return Err("plugin executable is empty".to_owned());
    }
    Ok(hasher.finalize_hex())
}

/// Self-contained pure-safe RFC 6234 SHA-256 streaming digest state used for local OCR binary
/// integrity checks without pulling extra hashing dependencies into `cbx-app`.
struct StreamingSha256 {
    state: [u32; 8],
    pending: [u8; 64],
    pending_len: usize,
    total_bytes: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

impl StreamingSha256 {
    const fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            pending: [0; 64],
            pending_len: 0,
            total_bytes: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(data.len() as u64);
        if self.pending_len > 0 {
            let take = (64 - self.pending_len).min(data.len());
            self.pending[self.pending_len..self.pending_len + take].copy_from_slice(&data[..take]);
            self.pending_len += take;
            data = &data[take..];
            if self.pending_len == 64 {
                let block = self.pending;
                self.compress_block(&block);
                self.pending_len = 0;
            }
        }
        let (blocks, remainder) = data.as_chunks::<64>();
        for block in blocks {
            self.compress_block(block);
        }
        if !remainder.is_empty() {
            self.pending[..remainder.len()].copy_from_slice(remainder);
            self.pending_len = remainder.len();
        }
    }

    fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes.wrapping_mul(8);
        self.pending[self.pending_len] = 0x80;
        self.pending_len += 1;

        if self.pending_len > 56 {
            for b in &mut self.pending[self.pending_len..64] {
                *b = 0;
            }
            let block = self.pending;
            self.compress_block(&block);
            self.pending_len = 0;
        }
        for b in &mut self.pending[self.pending_len..56] {
            *b = 0;
        }
        self.pending[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let final_block = self.pending;
        self.compress_block(&final_block);

        let mut out = String::with_capacity(64);
        for word in self.state {
            out.push_str(&format!("{word:08x}"));
        }
        out
    }

    fn compress_block(&mut self, block: &[u8; 64]) {
        let mut w = [0_u32; 64];
        let (words, _) = block.as_chunks::<4>();
        for (i, chunk) in words.iter().enumerate() {
            w[i] = u32::from_be_bytes(*chunk);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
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

    #[test]
    fn streaming_sha256_matches_rfc6234_test_vectors() {
        let empty = StreamingSha256::new().finalize_hex();
        assert_eq!(
            empty,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        let mut abc = StreamingSha256::new();
        abc.update(b"abc");
        assert_eq!(
            abc.finalize_hex(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        let mut multi_block = StreamingSha256::new();
        multi_block.update(b"abcdbcdecdefdefgefghfghighijhijk");
        multi_block.update(b"ijkljklmklmnlmnomnopnopq");
        assert_eq!(
            multi_block.finalize_hex(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }
}
