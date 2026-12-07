//! Appearance preferences section covering theme mode, dark and light theme swatches,
//! proportional UI scaling, custom surface and accent hex overrides, and native window vibrancy.

use std::rc::Rc;

use cbx_model::{AppConfig, LayoutSpec, RgbHex, ThemeId, ThemeMode};
use cbx_ui_primitives::{
    ThemePalette, hex_to_hsla, input_shield, mono_font_family, parse_hex_str_hsla,
    was_blind_drag_consumed,
};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, FontWeight, SharedString, Window, div, px};

use crate::platform_bridge::ui_weight_bold;

use super::SettingsView;
use super::shared::{clean_segment_bar, clean_toggle_row, section_header, soft_group};

const UI_SCALE_PRESETS: &[u16] = &[100, 115, 125, 140];
const CUSTOM_SURFACE_PRESETS: &[&str] = &["#F3F1EC", "#E8F0E8", "#EAEEF3", "#121826", "#1E2025"];
const CUSTOM_ACCENT_PRESETS: &[&str] = &[
    "#475569", "#5B7FA6", "#4D8B74", "#B07D56", "#7C6FA6", "#B86B77",
];

struct CustomColorRowSpec<'a> {
    key: &'static str,
    title: &'a str,
    subtitle: &'a str,
    presets: &'static [&'static str],
    active_hex: Option<&'a str>,
    input: &'a Entity<InputState>,
    is_surface: bool,
}

#[derive(Clone, Copy)]
struct ThemeSwatch {
    bg: RgbHex,
    pane: RgbHex,
    accent: RgbHex,
}

impl ThemeSwatch {
    const fn from_theme_id(id: ThemeId) -> Self {
        let tokens = id.tokens();
        Self {
            bg: tokens.bg_window,
            pane: tokens.bg_surface,
            accent: tokens.accent_blue,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ParsedCustomHex {
    Clear,
    Normalized(String),
    Invalid,
}

fn parse_custom_hex_input(raw: &str) -> ParsedCustomHex {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ParsedCustomHex::Clear;
    }
    match RgbHex::parse_hex(trimmed) {
        Some(hex) => ParsedCustomHex::Normalized(hex.to_hex_string()),
        None => ParsedCustomHex::Invalid,
    }
}

impl SettingsView {
    pub(super) fn apply_surface_hex_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = self.surface_hex_input.read(cx).value().to_string();
        match parse_custom_hex_input(&raw) {
            ParsedCustomHex::Clear => {
                self.custom_color_error = None;
                self.runtime.update_config(|c| c.custom_surface_hex = None);
            }
            ParsedCustomHex::Normalized(normalized) => {
                self.custom_color_error = None;
                self.surface_hex_input
                    .update(cx, |s, cx| s.set_value(normalized.clone(), window, cx));
                self.runtime
                    .update_config(|c| c.custom_surface_hex = Some(normalized));
            }
            ParsedCustomHex::Invalid => {
                self.custom_color_error =
                    Some(crate::t!("settings.appearance.custom_hex_invalid").into_owned());
            }
        }
        cx.notify();
    }

    pub(super) fn apply_accent_hex_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = self.accent_hex_input.read(cx).value().to_string();
        match parse_custom_hex_input(&raw) {
            ParsedCustomHex::Clear => {
                self.custom_color_error = None;
                self.runtime.update_config(|c| c.custom_accent_hex = None);
            }
            ParsedCustomHex::Normalized(normalized) => {
                self.custom_color_error = None;
                self.accent_hex_input
                    .update(cx, |s, cx| s.set_value(normalized.clone(), window, cx));
                self.runtime
                    .update_config(|c| c.custom_accent_hex = Some(normalized));
            }
            ParsedCustomHex::Invalid => {
                self.custom_color_error =
                    Some(crate::t!("settings.appearance.custom_hex_invalid").into_owned());
            }
        }
        cx.notify();
    }

    /// Renders Appearance, dual-theme palette, proportional UI scale, and custom colors settings.
    pub(super) fn render_appearance(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_mode = Rc::clone(&self.runtime);
        let rt_vib = Rc::clone(&self.runtime);

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(clean_segment_bar(
                palette.bg_code,
                vec![
                    (
                        crate::t!("settings.appearance.mode_system").into_owned(),
                        cfg.theme_mode == ThemeMode::System,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_mode);
                            move |_, _, _, cx| {
                                rt.update_config(|c| c.theme_mode = ThemeMode::System);
                                cx.notify();
                            }
                        })),
                    ),
                    (
                        crate::t!("settings.appearance.mode_dark").into_owned(),
                        cfg.theme_mode == ThemeMode::AlwaysDark,
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_mode);
                            move |_, _, _, cx| {
                                rt.update_config(|c| c.theme_mode = ThemeMode::AlwaysDark);
                                cx.notify();
                            }
                        })),
                    ),
                    (
                        crate::t!("settings.appearance.mode_light").into_owned(),
                        cfg.theme_mode == ThemeMode::AlwaysLight,
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_mode.update_config(|c| c.theme_mode = ThemeMode::AlwaysLight);
                            cx.notify();
                        })),
                    ),
                ],
                palette,
            ))
            .child(section_header(
                &crate::t!("settings.appearance.dark_palette"),
                None,
                palette,
            ))
            .child(self.render_theme_cards_grid(cfg, palette, cx))
            .child(section_header(
                &crate::t!("settings.appearance.ui_scale"),
                Some(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent_blue)
                        .child(format!(
                            "{:.0} × {:.0} px",
                            cfg.scaled_dual_width(),
                            cfg.scaled_window_height()
                        ))
                        .into_any_element(),
                ),
                palette,
            ))
            .child(self.render_ui_scale_controls(cfg, palette, cx))
            .child(section_header(
                &crate::t!("settings.appearance.custom_colors_title"),
                None,
                palette,
            ))
            .child(
                soft_group(11.0, 12.0, 11.0, palette)
                    .child(self.render_custom_color_row(
                        CustomColorRowSpec {
                            key: "surface",
                            title: &crate::t!("settings.appearance.custom_surface"),
                            subtitle: &crate::t!("settings.appearance.custom_surface_sub"),
                            presets: CUSTOM_SURFACE_PRESETS,
                            active_hex: cfg.custom_surface_hex.as_deref(),
                            input: &self.surface_hex_input,
                            is_surface: true,
                        },
                        palette,
                        cx,
                    ))
                    .child(self.render_custom_color_row(
                        CustomColorRowSpec {
                            key: "accent",
                            title: &crate::t!("settings.appearance.custom_accent"),
                            subtitle: &crate::t!("settings.appearance.custom_accent_sub"),
                            presets: CUSTOM_ACCENT_PRESETS,
                            active_hex: cfg.custom_accent_hex.as_deref(),
                            input: &self.accent_hex_input,
                            is_surface: false,
                        },
                        palette,
                        cx,
                    )),
            )
            .child(if let Some(err) = &self.custom_color_error {
                div()
                    .w_full()
                    .rounded(px(7.0))
                    .bg(palette.accent_amber_soft)
                    .px(px(10.0))
                    .py(px(6.0))
                    .text_size(px(10.0))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_red)
                    .child(err.clone())
            } else {
                div()
                    .w_full()
                    .rounded(px(7.0))
                    .bg(palette.accent_green_soft)
                    .px(px(10.0))
                    .py(px(6.0))
                    .text_size(px(9.5))
                    .line_height(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent_green)
                    .child(crate::t!("settings.appearance.custom_wcag_hint").into_owned())
            })
            .child(soft_group(10.0, 14.0, 8.0, palette).child(clean_toggle_row(
                "toggle-vibrancy",
                "系统原生毛玻璃",
                "Mica / Vibrancy · 全站 0px 零描边色阶分层",
                cfg.window_vibrancy,
                palette,
                cx.listener(move |_, _, _, cx| {
                    rt_vib.update_config(|c| c.window_vibrancy = !c.window_vibrancy);
                    cx.notify();
                }),
            )))
            .into_any_element()
    }

    fn render_theme_cards_grid(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_dark_1 = Rc::clone(&self.runtime);
        let rt_dark_2 = Rc::clone(&self.runtime);
        let rt_light_1 = Rc::clone(&self.runtime);
        let rt_light_2 = Rc::clone(&self.runtime);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(10.0))
                    .child(theme_preview_card(
                        ThemeId::ZedOneDark,
                        "Dark",
                        ThemeSwatch::from_theme_id(ThemeId::ZedOneDark),
                        cfg.dark_theme == ThemeId::ZedOneDark,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_dark_1.update_config(|c| c.dark_theme = ThemeId::ZedOneDark);
                            cx.notify();
                        }),
                    ))
                    .child(theme_preview_card(
                        ThemeId::CatppuccinMocha,
                        "Mocha",
                        ThemeSwatch::from_theme_id(ThemeId::CatppuccinMocha),
                        cfg.dark_theme == ThemeId::CatppuccinMocha,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_dark_2.update_config(|c| c.dark_theme = ThemeId::CatppuccinMocha);
                            cx.notify();
                        }),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(10.0))
                    .child(theme_preview_card(
                        ThemeId::MinimalLight,
                        "Light",
                        ThemeSwatch::from_theme_id(ThemeId::MinimalLight),
                        cfg.light_theme == ThemeId::MinimalLight,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_light_1.update_config(|c| c.light_theme = ThemeId::MinimalLight);
                            cx.notify();
                        }),
                    ))
                    .child(theme_preview_card(
                        ThemeId::CatppuccinLatte,
                        "Latte",
                        ThemeSwatch::from_theme_id(ThemeId::CatppuccinLatte),
                        cfg.light_theme == ThemeId::CatppuccinLatte,
                        palette,
                        cx.listener(move |_, _, _, cx| {
                            rt_light_2.update_config(|c| c.light_theme = ThemeId::CatppuccinLatte);
                            cx.notify();
                        }),
                    )),
            )
            .into_any_element()
    }

    fn render_ui_scale_controls(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        soft_group(10.0, 12.0, 8.0, palette)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(div().flex().items_center().gap(px(5.0)).children(
                        UI_SCALE_PRESETS.iter().copied().map(|pct| {
                            let active = cfg.normalized_ui_scale_percent() == pct;
                            let rt_scale = Rc::clone(&self.runtime);
                            div()
                                .id(SharedString::from(format!("ui-scale-preset-{pct}")))
                                .cursor_pointer()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(6.0))
                                .bg(if active {
                                    palette.accent_blue_soft
                                } else {
                                    palette.bg_elevated
                                })
                                .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
                                .font_family(mono_font_family())
                                .text_size(px(10.5))
                                .line_height(px(14.0))
                                .font_weight(if active {
                                    FontWeight::MEDIUM
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if active {
                                    palette.accent_blue
                                } else {
                                    palette.text_secondary
                                })
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    if !was_blind_drag_consumed() {
                                        rt_scale.update_config(|c| c.ui_scale_percent = pct);
                                        cx.notify();
                                    }
                                }))
                                .child(format!("{pct}%"))
                        }),
                    ))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("ui-scale-dec")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .font_family(mono_font_family())
                                    .text_size(px(11.0))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener({
                                        let rt_dec = Rc::clone(&self.runtime);
                                        move |_, _, _, cx| {
                                            if !was_blind_drag_consumed() {
                                                rt_dec.update_config(|c| {
                                                    c.ui_scale_percent = AppConfig::step_ui_scale(
                                                        c.normalized_ui_scale_percent(),
                                                        -(AppConfig::UI_SCALE_STEP as i16),
                                                    );
                                                });
                                                cx.notify();
                                            }
                                        }
                                    }))
                                    .child("−"),
                            )
                            .child(
                                div()
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.bg_code)
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.text_primary)
                                    .child(format!("{}%", cfg.normalized_ui_scale_percent())),
                            )
                            .child(
                                div()
                                    .id("ui-scale-inc")
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .font_family(mono_font_family())
                                    .text_size(px(11.0))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener({
                                        let rt_inc = Rc::clone(&self.runtime);
                                        move |_, _, _, cx| {
                                            if !was_blind_drag_consumed() {
                                                rt_inc.update_config(|c| {
                                                    c.ui_scale_percent = AppConfig::step_ui_scale(
                                                        c.normalized_ui_scale_percent(),
                                                        AppConfig::UI_SCALE_STEP as i16,
                                                    );
                                                });
                                                cx.notify();
                                            }
                                        }
                                    }))
                                    .child("+"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_custom_color_row(
        &self,
        spec: CustomColorRowSpec<'_>,
        palette: &ThemePalette,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let is_surface = spec.is_surface;
        let preview_dot_color =
            spec.active_hex
                .and_then(parse_hex_str_hsla)
                .unwrap_or(if is_surface {
                    palette.bg_window
                } else {
                    palette.accent_blue
                });
        let is_default = spec.active_hex.is_none();

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(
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
                            .gap(px(1.5))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .line_height(px(14.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(spec.title.to_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(spec.subtitle.to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .w(px(92.0))
                                    .h(px(24.0))
                                    .rounded(px(6.0))
                                    .bg(palette.bg_input)
                                    .px(px(6.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .size(px(10.0))
                                            .flex_shrink_0()
                                            .rounded(px(99.0))
                                            .bg(preview_dot_color),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(mono_font_family())
                                            .text_size(px(10.0))
                                            .line_height(px(13.0))
                                            .child(input_shield(
                                                SharedString::from(format!(
                                                    "custom-hex-shield-{}",
                                                    spec.key
                                                )),
                                                Input::new(spec.input)
                                                    .appearance(false)
                                                    .bordered(false)
                                                    .focus_bordered(false)
                                                    .text_size(px(10.0))
                                                    .into_any_element(),
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "custom-hex-apply-{}",
                                        spec.key
                                    )))
                                    .cursor_pointer()
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.accent_blue_soft)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.accent_blue)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            if is_surface {
                                                this.apply_surface_hex_input(win, cx);
                                            } else {
                                                this.apply_accent_hex_input(win, cx);
                                            }
                                        }
                                    }))
                                    .child(
                                        crate::t!("settings.appearance.custom_apply").into_owned(),
                                    ),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "custom-hex-reset-{}",
                                        spec.key
                                    )))
                                    .cursor_pointer()
                                    .px(px(7.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(palette.bg_elevated)
                                    .hover(|s| s.bg(palette.bg_hover))
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(palette.text_secondary)
                                    .on_click(cx.listener(move |this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.custom_color_error = None;
                                            if is_surface {
                                                this.surface_hex_input
                                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                                this.runtime
                                                    .update_config(|c| c.custom_surface_hex = None);
                                            } else {
                                                this.accent_hex_input
                                                    .update(cx, |s, cx| s.set_value("", win, cx));
                                                this.runtime
                                                    .update_config(|c| c.custom_accent_hex = None);
                                            }
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        crate::t!("settings.appearance.custom_reset").into_owned(),
                                    ),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.5))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "custom-swatch-def-{}",
                                spec.key
                            )))
                            .cursor_pointer()
                            .size(px(22.0))
                            .rounded(px(99.0))
                            .bg(if is_default {
                                palette.accent_blue_soft
                            } else {
                                palette.bg_elevated
                            })
                            .hover(|s| s.bg(palette.bg_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(8.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_default {
                                palette.accent_blue
                            } else {
                                palette.text_secondary
                            })
                            .on_click(cx.listener(move |this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.custom_color_error = None;
                                    if is_surface {
                                        this.surface_hex_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                        this.runtime.update_config(|c| c.custom_surface_hex = None);
                                    } else {
                                        this.accent_hex_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                        this.runtime.update_config(|c| c.custom_accent_hex = None);
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(
                                crate::t!("settings.appearance.custom_default_short").into_owned(),
                            ),
                    )
                    .children(spec.presets.iter().copied().map(|hex_str| {
                        let selected = spec
                            .active_hex
                            .is_some_and(|cur| cur.eq_ignore_ascii_case(hex_str));
                        let dot_color = parse_hex_str_hsla(hex_str).unwrap_or(palette.accent_blue);
                        div()
                            .id(SharedString::from(format!(
                                "custom-swatch-{}-{}",
                                spec.key, hex_str
                            )))
                            .cursor_pointer()
                            .size(px(22.0))
                            .rounded(px(99.0))
                            .bg(if selected {
                                palette.accent_blue_soft
                            } else {
                                palette.bg_elevated
                            })
                            .hover(|s| s.bg(palette.bg_hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(move |this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.custom_color_error = None;
                                    let hex_owned = hex_str.to_owned();
                                    if is_surface {
                                        this.surface_hex_input.update(cx, |s, cx| {
                                            s.set_value(hex_owned.clone(), win, cx)
                                        });
                                        this.runtime.update_config(|c| {
                                            c.custom_surface_hex = Some(hex_owned);
                                        });
                                    } else {
                                        this.accent_hex_input.update(cx, |s, cx| {
                                            s.set_value(hex_owned.clone(), win, cx)
                                        });
                                        this.runtime.update_config(|c| {
                                            c.custom_accent_hex = Some(hex_owned);
                                        });
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(div().size(px(14.0)).rounded(px(99.0)).bg(dot_color))
                    })),
            )
            .into_any_element()
    }
}

fn theme_preview_card(
    id: ThemeId,
    tag: &'static str,
    swatch: ThemeSwatch,
    active: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "theme-card-{}",
            id.display_name()
        )))
        .cursor_pointer()
        .flex_1()
        .rounded(px(LayoutSpec::SETTINGS_CARD_RADIUS))
        .bg(if active {
            palette.bg_selected
        } else {
            palette.bg_code
        })
        .hover(|s| if active { s } else { s.bg(palette.bg_hover) })
        .px(px(12.0))
        .py(px(10.0))
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .w_full()
                .h(px(24.0))
                .rounded(px(6.0))
                .bg(hex_to_hsla(swatch.bg, 1.0))
                .px(px(6.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .h(px(12.0))
                        .rounded(px(4.0))
                        .bg(hex_to_hsla(swatch.pane, 1.0)),
                )
                .child(
                    div()
                        .w(px(16.0))
                        .h(px(12.0))
                        .rounded(px(4.0))
                        .bg(hex_to_hsla(swatch.accent, 1.0)),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .font_weight(if active {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if active {
                            palette.accent_blue
                        } else {
                            palette.text_primary
                        })
                        .child(id.display_name()),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .line_height(px(13.0))
                        .text_color(if active {
                            palette.accent_blue
                        } else {
                            palette.text_muted
                        })
                        .child(tag),
                ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_hex_input_normalizes_clears_and_rejects_invalid() {
        assert_eq!(parse_custom_hex_input("   "), ParsedCustomHex::Clear);
        assert_eq!(
            parse_custom_hex_input(" #f3f1ec "),
            ParsedCustomHex::Normalized("#F3F1EC".to_owned())
        );
        assert_eq!(
            parse_custom_hex_input("475569"),
            ParsedCustomHex::Normalized("#475569".to_owned())
        );
        assert_eq!(parse_custom_hex_input("#ZZZZZZ"), ParsedCustomHex::Invalid);
    }

    #[test]
    fn custom_color_presets_are_valid_hex_values() {
        for hex in CUSTOM_SURFACE_PRESETS
            .iter()
            .chain(CUSTOM_ACCENT_PRESETS.iter())
        {
            assert!(RgbHex::parse_hex(hex).is_some(), "invalid preset: {hex}");
        }
    }
}
