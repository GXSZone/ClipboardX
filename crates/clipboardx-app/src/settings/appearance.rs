use std::rc::Rc;

use clipboardx_model::{AppConfig, LayoutSpec, RgbHex, ThemeId, ThemeMode};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FontWeight, MouseButton, SharedString, Window, div, px,
};
use rust_i18n::t;

use crate::icons::{input_shield, reset_blind_drag_click_guard, was_blind_drag_consumed};
use crate::theme::glass::with_alpha;
use crate::theme::{
    GlassTokens, ThemePalette, hex_to_hsla, mono_font_family, parse_hex_str_hsla, ui_weight_bold,
};

use super::SettingsView;
use super::shared::{
    SegmentClickHandler, SlidingSegmentSpec, clean_toggle_row, divided_card, pill_input_well,
    secondary_pill, section_header, sliding_segment_bar, soft_group, status_green_capsule,
    uniform_track_slot_widths,
};

pub(super) const UI_SCALE_PRESETS: &[u16] = &[100, 115, 125, 140];
pub(super) const UI_SCALE_SLOT_WIDTHS: [f32; 4] = [43.0, 42.0, 43.0, 43.0];

const CUSTOM_SURFACE_PRESETS: &[&str] = &["#F3F1EC", "#E8F0E8", "#EAEEF3", "#121826", "#1E2025"];
const CUSTOM_ACCENT_PRESETS: &[&str] = &[
    "#007AFF", "#475569", "#5B7FA6", "#4D8B74", "#B07D56", "#7C6FA6", "#B86B77",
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
                    Some(t!("settings.appearance.custom_hex_invalid").to_string());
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
                    Some(t!("settings.appearance.custom_hex_invalid").to_string());
            }
        }
        cx.notify();
    }

    /// Renders Appearance, dual-theme palette, proportional UI scale, custom colors, and glass vibrancy settings.
    pub(super) fn render_appearance(
        &self,
        cfg: &AppConfig,
        palette: &ThemePalette,
        glass: &GlassTokens,
        content_inner_w: f32,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rt_mode = Rc::clone(&self.runtime);
        let rt_vib = Rc::clone(&self.runtime);
        let full_w3 = uniform_track_slot_widths(content_inner_w, 3, 2.5, 2.0);
        let theme_mode_idx = match cfg.theme_mode {
            ThemeMode::System => 0,
            ThemeMode::AlwaysDark => 1,
            ThemeMode::AlwaysLight => 2,
        };

        let wcag_or_err = if let Some(err) = &self.custom_color_error {
            div()
                .w_full()
                .min_h(px(34.0))
                .rounded_full()
                .bg(palette.accent_amber_soft)
                .border(px(0.75))
                .border_color(with_alpha(palette.accent_red, 0.25))
                .px(px(13.0))
                .py(px(8.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .size(px(7.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(glass.danger_text),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(ui_weight_bold())
                        .text_color(glass.danger_text)
                        .truncate()
                        .child(err.clone()),
                )
                .into_any_element()
        } else {
            let hint_raw = t!("settings.appearance.custom_wcag_hint").to_string();
            let clean_hint = hint_raw.trim_start_matches('●').trim_start().to_owned();
            status_green_capsule(clean_hint, None, glass)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "theme-mode",
                    slot_widths: &full_w3,
                    track_height: 29.0,
                    pad_x: 2.5,
                    pad_y: 2.0,
                    slot_gap: 2.0,
                    font_px: 10.5,
                    monospace: false,
                    active_index: Some(theme_mode_idx),
                },
                vec![
                    (
                        t!("settings.appearance.mode_system").to_string(),
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_mode);
                            move |_, _, _, cx| {
                                rt.update_config(|c| c.theme_mode = ThemeMode::System);
                                cx.notify();
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        t!("settings.appearance.mode_dark").to_string(),
                        Rc::new(cx.listener({
                            let rt = Rc::clone(&rt_mode);
                            move |_, _, _, cx| {
                                rt.update_config(|c| c.theme_mode = ThemeMode::AlwaysDark);
                                cx.notify();
                            }
                        })) as SegmentClickHandler,
                    ),
                    (
                        t!("settings.appearance.mode_light").to_string(),
                        Rc::new(cx.listener(move |_, _, _, cx| {
                            rt_mode.update_config(|c| c.theme_mode = ThemeMode::AlwaysLight);
                            cx.notify();
                        })) as SegmentClickHandler,
                    ),
                ],
                &self.theme_mode_pill_spring,
                glass,
            ))
            .child(section_header(
                &t!("settings.appearance.dark_palette"),
                None,
                glass,
            ))
            .child(self.render_theme_cards_grid(cfg, glass, cx))
            .child(section_header(
                &t!("settings.appearance.ui_scale"),
                Some(
                    div()
                        .font_family(mono_font_family())
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.accent_text)
                        .child(format!(
                            "{:.0} × {:.0} px",
                            cfg.scaled_dual_width(),
                            cfg.scaled_window_height()
                        ))
                        .into_any_element(),
                ),
                glass,
            ))
            .child(self.render_ui_scale_controls(cfg, glass, cx))
            .child(section_header(
                &t!("settings.appearance.custom_colors_title"),
                None,
                glass,
            ))
            .child(divided_card(
                vec![
                    self.render_custom_color_row(
                        CustomColorRowSpec {
                            key: "surface",
                            title: &t!("settings.appearance.custom_surface"),
                            subtitle: &t!("settings.appearance.custom_surface_sub"),
                            presets: CUSTOM_SURFACE_PRESETS,
                            active_hex: cfg.custom_surface_hex.as_deref(),
                            input: &self.surface_hex_input,
                            is_surface: true,
                        },
                        palette,
                        glass,
                        cx,
                    ),
                    self.render_custom_color_row(
                        CustomColorRowSpec {
                            key: "accent",
                            title: &t!("settings.appearance.custom_accent"),
                            subtitle: &t!("settings.appearance.custom_accent_sub"),
                            presets: CUSTOM_ACCENT_PRESETS,
                            active_hex: cfg.custom_accent_hex.as_deref(),
                            input: &self.accent_hex_input,
                            is_surface: false,
                        },
                        palette,
                        glass,
                        cx,
                    ),
                ],
                glass,
            ))
            .child(wcag_or_err)
            .child(divided_card(
                vec![clean_toggle_row(
                    "toggle-vibrancy",
                    &t!("settings.appearance.vibrancy_glass"),
                    &t!("settings.appearance.vibrancy_glass_sub"),
                    cfg.window_vibrancy,
                    self.toggle_motion("toggle-vibrancy", cfg.window_vibrancy),
                    glass,
                    cx.listener(move |this, _, _, cx| {
                        let updated = rt_vib.update_config(|c| {
                            c.window_vibrancy = !c.window_vibrancy;
                        });
                        this.trigger_toggle_motion("toggle-vibrancy", updated.window_vibrancy);
                        cx.notify();
                    }),
                )],
                glass,
            ))
            .into_any_element()
    }

    fn render_theme_cards_grid(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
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
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(8.0))
                    .child(theme_preview_card(
                        ThemeId::ZedOneDark,
                        "Dark",
                        ThemeSwatch::from_theme_id(ThemeId::ZedOneDark),
                        cfg.dark_theme == ThemeId::ZedOneDark,
                        glass,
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
                        glass,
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
                    .gap(px(8.0))
                    .child(theme_preview_card(
                        ThemeId::MinimalLight,
                        "Light",
                        ThemeSwatch::from_theme_id(ThemeId::MinimalLight),
                        cfg.light_theme == ThemeId::MinimalLight,
                        glass,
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
                        glass,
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
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let active_idx = UI_SCALE_PRESETS
            .iter()
            .position(|&p| p == cfg.normalized_ui_scale_percent());
        let scale_items: Vec<(String, SegmentClickHandler)> = UI_SCALE_PRESETS
            .iter()
            .copied()
            .map(|pct| {
                let rt_scale = Rc::clone(&self.runtime);
                (
                    format!("{pct}%"),
                    Rc::new(cx.listener(move |_, _, _, cx| {
                        rt_scale.update_config(|c| c.ui_scale_percent = pct);
                        cx.notify();
                    })) as SegmentClickHandler,
                )
            })
            .collect();

        soft_group(8.0, 13.0, 0.0, glass)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(sliding_segment_bar(
                        SlidingSegmentSpec {
                            id_prefix: "ui-scale-preset",
                            slot_widths: &UI_SCALE_SLOT_WIDTHS,
                            track_height: 23.0,
                            pad_x: 2.0,
                            pad_y: 1.5,
                            slot_gap: 2.0,
                            font_px: 10.0,
                            monospace: true,
                            active_index: active_idx,
                        },
                        scale_items,
                        &self.ui_scale_pill_spring,
                        glass,
                    ))
                    // Unified `− 125% +` stepper pill (`r=999`)
                    .child(
                        div()
                            .h(px(25.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(glass.keycap_bg)
                            .border(px(0.75))
                            .border_color(glass.keycap_border)
                            .px(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .id("ui-scale-dec")
                                    .cursor_pointer()
                                    .size(px(19.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(glass.close_btn_hover_bg))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(mono_font_family())
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(glass.text_secondary)
                                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                                        reset_blind_drag_click_guard();
                                    })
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
                                    .px(px(5.0))
                                    .font_family(mono_font_family())
                                    .text_size(px(10.5))
                                    .line_height(px(14.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(glass.text_strong)
                                    .child(format!("{}%", cfg.normalized_ui_scale_percent())),
                            )
                            .child(
                                div()
                                    .id("ui-scale-inc")
                                    .cursor_pointer()
                                    .size(px(19.0))
                                    .rounded_full()
                                    .hover(|s| s.bg(glass.close_btn_hover_bg))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .font_family(mono_font_family())
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(glass.text_secondary)
                                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                                        reset_blind_drag_click_guard();
                                    })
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
        glass: &GlassTokens,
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
            .px(px(13.0))
            .py(px(9.0))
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
                                    .text_size(px(11.5))
                                    .line_height(px(16.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.text_strong)
                                    .child(spec.title.to_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(9.5))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .truncate()
                                    .child(spec.subtitle.to_owned()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                pill_input_well(24.0, glass)
                                    .w(px(88.0))
                                    .px(px(8.0))
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .size(px(9.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(preview_dot_color)
                                            .border(px(0.5))
                                            .border_color(glass.hairline_border_strong),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family(mono_font_family())
                                            .text_size(px(10.0))
                                            .line_height(px(13.5))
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
                            .child(secondary_pill(
                                format!("custom-hex-apply-{}", spec.key),
                                t!("settings.appearance.custom_apply").to_string(),
                                22.0,
                                true,
                                glass,
                                cx.listener(move |this, _, win, cx| {
                                    if is_surface {
                                        this.apply_surface_hex_input(win, cx);
                                    } else {
                                        this.apply_accent_hex_input(win, cx);
                                    }
                                }),
                            ))
                            .child(secondary_pill(
                                format!("custom-hex-reset-{}", spec.key),
                                t!("settings.appearance.custom_reset").to_string(),
                                22.0,
                                false,
                                glass,
                                cx.listener(move |this, _, win, cx| {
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
                                }),
                            )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .text_size(px(9.5))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_subtle)
                            .child(t!("settings.appearance.presets_label").to_string()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "custom-swatch-def-{}",
                                spec.key
                            )))
                            .cursor_pointer()
                            .size(px(20.0))
                            .rounded_full()
                            .bg(if is_default {
                                glass.accent_soft_bg
                            } else {
                                glass.close_btn_bg
                            })
                            .border(if is_default { px(1.5) } else { px(0.75) })
                            .border_color(if is_default {
                                glass.accent_primary
                            } else {
                                glass.hairline_border
                            })
                            .hover(|s| s.bg(glass.close_btn_hover_bg))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(8.5))
                            .font_weight(ui_weight_bold())
                            .text_color(if is_default {
                                glass.accent_text
                            } else {
                                glass.text_secondary
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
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
                            .child(t!("settings.appearance.custom_default_short").to_string()),
                    )
                    .children(spec.presets.iter().copied().map(|hex_str| {
                        let selected = spec
                            .active_hex
                            .is_some_and(|cur| cur.eq_ignore_ascii_case(hex_str));
                        let dot_color = parse_hex_str_hsla(hex_str).unwrap_or(glass.accent_primary);
                        div()
                            .id(SharedString::from(format!(
                                "custom-swatch-{}-{}",
                                spec.key, hex_str
                            )))
                            .cursor_pointer()
                            .size(px(20.0))
                            .rounded_full()
                            .border(if selected { px(1.5) } else { px(0.75) })
                            .border_color(if selected {
                                glass.accent_primary
                            } else {
                                glass.hairline_border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                reset_blind_drag_click_guard();
                            })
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
                            .child(div().size(px(13.0)).rounded_full().bg(dot_color))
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
    glass: &GlassTokens,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(format!(
            "theme-card-{}",
            id.display_name()
        )))
        .cursor_pointer()
        .flex_1()
        .min_w_0()
        .rounded(px(LayoutSpec::SUBCARD_RADIUS))
        .bg(if active {
            glass.selected_row_bg
        } else {
            glass.card_bg_subtle
        })
        .border(if active { px(1.5) } else { px(0.75) })
        .border_color(if active {
            glass.selected_card_border
        } else {
            glass.hairline_border
        })
        .when(active, |el| el.shadow(glass.selected_option_card_shadow()))
        .hover(|s| if active { s } else { s.bg(glass.card_bg) })
        .px(px(11.0))
        .py(px(9.0))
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
        .gap(px(7.0))
        .child(
            div()
                .w_full()
                .h(px(24.0))
                .rounded(px(7.0))
                .bg(hex_to_hsla(swatch.bg, 1.0))
                .border(px(0.5))
                .border_color(glass.hairline_border_strong)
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
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.0))
                        .line_height(px(15.0))
                        .font_weight(if active {
                            ui_weight_bold()
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if active {
                            glass.accent_text
                        } else {
                            glass.text_strong
                        })
                        .truncate()
                        .child(id.display_name()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(9.5))
                                .line_height(px(13.0))
                                .text_color(if active {
                                    with_alpha(glass.accent_text, 0.8)
                                } else {
                                    glass.text_muted
                                })
                                .child(tag),
                        )
                        .when(active, |el| {
                            el.child(div().size(px(6.0)).rounded_full().bg(glass.accent_primary))
                        }),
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
