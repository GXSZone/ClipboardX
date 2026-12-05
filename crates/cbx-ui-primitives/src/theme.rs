//! Theme palette derivation, Apple Liquid Glass material tokens, and signature-keyed caching.

use std::borrow::Cow;

use cbx_model::{AppConfig, RgbHex, ThemeId, ThemeMode, ThemeSignature, ThemeTokens};
use gpui_kit::{
    App, Background, FontWeight, Hsla, Rgba, WindowAppearance, linear_color_stop, linear_gradient,
};

const FIRA_CODE_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/FiraCode-Regular.ttf");
const FIRA_CODE_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/FiraCode-Medium.ttf");
const FIRA_CODE_BOLD: &[u8] = include_bytes!("../../../assets/fonts/FiraCode-Bold.ttf");

/// Registers embedded Fira Code monospace weights into the GPUI text system.
pub fn register_embedded_fonts(cx: &App) {
    let fonts = vec![
        Cow::Borrowed(FIRA_CODE_REGULAR),
        Cow::Borrowed(FIRA_CODE_MEDIUM),
        Cow::Borrowed(FIRA_CODE_BOLD),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(error = %err, "failed to register embedded Fira Code font faces");
    }
}

/// Primary UI font family.
pub const fn ui_font_family() -> &'static str {
    "Noto Sans SC"
}

/// Monospace font family embedded directly into the binary.
pub const fn mono_font_family() -> &'static str {
    "Fira Code"
}

/// Balanced heading font weight avoiding synthetic bold inflation on DirectWrite renderers.
pub const fn ui_weight_bold(prefer_semibold: bool) -> FontWeight {
    if prefer_semibold {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::BOLD
    }
}

/// Converts a 24-bit [`RgbHex`] and opacity into GPUI [`Hsla`].
pub fn hex_to_hsla(rgb: RgbHex, alpha: f32) -> Hsla {
    Rgba {
        r: f32::from(rgb.r_u8()) / 255.0,
        g: f32::from(rgb.g_u8()) / 255.0,
        b: f32::from(rgb.b_u8()) / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
    .into()
}

/// Constructs an [`Hsla`] color from 8-bit RGB channels and opacity.
pub fn rgba_u8(r: u8, g: u8, b: u8, alpha: f32) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: alpha.clamp(0.0, 1.0),
    }
    .into()
}

/// Returns `color` with its alpha replaced by `alpha`.
pub fn with_alpha(mut color: Hsla, alpha: f32) -> Hsla {
    color.a = alpha.clamp(0.0, 1.0);
    color
}

/// Linearly interpolates between two floats.
#[inline]
pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Linearly interpolates two colors in linear-sRGB RGBA space to prevent hue wrap artifacts.
pub fn lerp_hsla(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let ra: Rgba = a.into();
    let rb: Rgba = b.into();
    let p = t.clamp(0.0, 1.0);
    Rgba {
        r: lerp_f32(ra.r, rb.r, p),
        g: lerp_f32(ra.g, rb.g, p),
        b: lerp_f32(ra.b, rb.b, p),
        a: lerp_f32(ra.a, rb.a, p),
    }
    .into()
}

fn mix_rgb(a: Hsla, b: Hsla, weight_b: f32) -> Hsla {
    lerp_hsla(a, b, weight_b)
}

fn lighten_rgb(color: Hsla, amount: f32) -> Hsla {
    mix_rgb(color, rgba_u8(255, 255, 255, color.a), amount)
}

fn darken_rgb(color: Hsla, amount: f32) -> Hsla {
    mix_rgb(color, rgba_u8(0, 0, 0, color.a), amount)
}

/// Builds a vertical top-to-bottom linear gradient background.
pub fn vertical_gradient(top: Hsla, bottom: Hsla) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(top, 0.0),
        linear_color_stop(bottom, 1.0),
    )
}

/// Resolves the effective [`ThemeId`] from [`AppConfig`] and the OS window appearance.
pub fn resolve_theme_id(config: &AppConfig, appearance: WindowAppearance) -> ThemeId {
    let system_dark = matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    match config.theme_mode {
        ThemeMode::System => {
            if system_dark {
                config.dark_theme
            } else {
                config.light_theme
            }
        }
        ThemeMode::AlwaysDark => config.dark_theme,
        ThemeMode::AlwaysLight => config.light_theme,
    }
}

/// Builds a copyable [`ThemeSignature`] identifying the current theme and glass settings.
pub fn theme_signature_for_config(
    config: &AppConfig,
    appearance: WindowAppearance,
) -> ThemeSignature {
    let system_is_dark = matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    ThemeSignature {
        resolved_theme: resolve_theme_id(config, appearance),
        system_is_dark,
        custom_surface: config
            .custom_surface_hex
            .as_deref()
            .and_then(RgbHex::parse_hex),
        custom_accent: config
            .custom_accent_hex
            .as_deref()
            .and_then(RgbHex::parse_hex),
        vibrancy_enabled: config.window_vibrancy,
    }
}

/// Resolved GPUI color palette derived from [`ThemeTokens`].
#[derive(Clone, Copy, Debug)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub dark_factor: f32,
    pub bg_window: Hsla,
    pub bg_surface: Hsla,
    pub bg_elevated: Hsla,
    pub bg_hover: Hsla,
    pub bg_selected: Hsla,
    pub bg_input: Hsla,
    pub bg_code: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub accent_blue: Hsla,
    pub accent_blue_soft: Hsla,
    pub accent_green: Hsla,
    pub accent_green_soft: Hsla,
    pub accent_amber: Hsla,
    pub accent_amber_soft: Hsla,
    pub accent_purple: Hsla,
    pub accent_purple_soft: Hsla,
    pub accent_red: Hsla,
    pub accent_on_primary: Hsla,
    pub shadow_primary_alpha: f32,
    pub shadow_tight_alpha: f32,
}

impl ThemePalette {
    pub fn from_signature(sig: ThemeSignature) -> Self {
        let base_dark = sig.resolved_theme.is_dark();
        let surface_str = sig.custom_surface.map(RgbHex::to_hex_string);
        let accent_str = sig.custom_accent.map(RgbHex::to_hex_string);
        let (tokens, is_dark) = sig.resolved_theme.tokens().with_custom_colors(
            base_dark,
            surface_str.as_deref(),
            accent_str.as_deref(),
        );
        Self::from_tokens(tokens, is_dark)
    }

    pub fn from_tokens(tokens: ThemeTokens, is_dark: bool) -> Self {
        Self {
            is_dark,
            dark_factor: if is_dark { 1.0 } else { 0.0 },
            bg_window: hex_to_hsla(tokens.bg_window, 1.0),
            bg_surface: hex_to_hsla(tokens.bg_surface, 1.0),
            bg_elevated: hex_to_hsla(tokens.bg_elevated, 1.0),
            bg_hover: hex_to_hsla(tokens.bg_hover, 1.0),
            bg_selected: hex_to_hsla(tokens.bg_selected, 1.0),
            bg_input: hex_to_hsla(tokens.bg_input, 1.0),
            bg_code: hex_to_hsla(tokens.bg_code, 1.0),
            text_primary: hex_to_hsla(tokens.text_primary, 1.0),
            text_secondary: hex_to_hsla(tokens.text_secondary, 1.0),
            text_muted: hex_to_hsla(tokens.text_muted, 1.0),
            accent_blue: hex_to_hsla(tokens.accent_blue, 1.0),
            accent_blue_soft: hex_to_hsla(tokens.accent_blue_soft, 1.0),
            accent_green: hex_to_hsla(tokens.accent_green, 1.0),
            accent_green_soft: hex_to_hsla(tokens.accent_green_soft, 1.0),
            accent_amber: hex_to_hsla(tokens.accent_amber, 1.0),
            accent_amber_soft: hex_to_hsla(tokens.accent_amber_soft, 1.0),
            accent_purple: hex_to_hsla(tokens.accent_purple, 1.0),
            accent_purple_soft: hex_to_hsla(tokens.accent_purple_soft, 1.0),
            accent_red: hex_to_hsla(tokens.accent_red, 1.0),
            accent_on_primary: hex_to_hsla(tokens.accent_on_primary, 1.0),
            shadow_primary_alpha: f32::from(tokens.shadow_primary_alpha) / 255.0,
            shadow_tight_alpha: f32::from(tokens.shadow_tight_alpha) / 255.0,
        }
    }

    pub fn lerp(from: &Self, to: &Self, t: f32) -> Self {
        let p = t.clamp(0.0, 1.0);
        if p <= 0.001 {
            return *from;
        }
        if p >= 0.999 {
            return *to;
        }
        Self {
            is_dark: if p < 0.5 { from.is_dark } else { to.is_dark },
            dark_factor: lerp_f32(from.dark_factor, to.dark_factor, p),
            bg_window: lerp_hsla(from.bg_window, to.bg_window, p),
            bg_surface: lerp_hsla(from.bg_surface, to.bg_surface, p),
            bg_elevated: lerp_hsla(from.bg_elevated, to.bg_elevated, p),
            bg_hover: lerp_hsla(from.bg_hover, to.bg_hover, p),
            bg_selected: lerp_hsla(from.bg_selected, to.bg_selected, p),
            bg_input: lerp_hsla(from.bg_input, to.bg_input, p),
            bg_code: lerp_hsla(from.bg_code, to.bg_code, p),
            text_primary: lerp_hsla(from.text_primary, to.text_primary, p),
            text_secondary: lerp_hsla(from.text_secondary, to.text_secondary, p),
            text_muted: lerp_hsla(from.text_muted, to.text_muted, p),
            accent_blue: lerp_hsla(from.accent_blue, to.accent_blue, p),
            accent_blue_soft: lerp_hsla(from.accent_blue_soft, to.accent_blue_soft, p),
            accent_green: lerp_hsla(from.accent_green, to.accent_green, p),
            accent_green_soft: lerp_hsla(from.accent_green_soft, to.accent_green_soft, p),
            accent_amber: lerp_hsla(from.accent_amber, to.accent_amber, p),
            accent_amber_soft: lerp_hsla(from.accent_amber_soft, to.accent_amber_soft, p),
            accent_purple: lerp_hsla(from.accent_purple, to.accent_purple, p),
            accent_purple_soft: lerp_hsla(from.accent_purple_soft, to.accent_purple_soft, p),
            accent_red: lerp_hsla(from.accent_red, to.accent_red, p),
            accent_on_primary: lerp_hsla(from.accent_on_primary, to.accent_on_primary, p),
            shadow_primary_alpha: lerp_f32(from.shadow_primary_alpha, to.shadow_primary_alpha, p),
            shadow_tight_alpha: lerp_f32(from.shadow_tight_alpha, to.shadow_tight_alpha, p),
        }
    }
}

/// Complete Liquid Glass optical material tokens derived from a [`ThemePalette`].
#[derive(Clone, Copy, Debug)]
pub struct GlassTokens {
    pub is_dark: bool,
    pub dark_factor: f32,

    // Window shell surfaces
    pub shell_bg: Hsla,
    pub shell_border: Hsla,
    pub shell_inset_highlight: Hsla,

    // Floating island containers (list pane, preview pane, compact mode, settings sidebar)
    pub island_left_bg: Hsla,
    pub island_left_border: Hsla,
    pub island_right_bg: Hsla,
    pub island_right_border: Hsla,
    pub island_compact_bg: Hsla,
    pub island_compact_border: Hsla,

    // Capsules, popovers, and desktop stickers
    pub search_bg: Hsla,
    pub search_bg_focused: Hsla,
    pub search_border: Hsla,
    pub search_border_focused: Hsla,
    pub search_focus_glow: Hsla,
    pub tool_capsule_bg: Hsla,
    pub tool_capsule_border: Hsla,
    pub popover_bg: Hsla,
    pub popover_border: Hsla,
    pub sticker_bg: Hsla,
    pub sticker_header_bg: Hsla,
    pub sticker_border: Hsla,

    // Inner cards, hairlines, selected rows, and recessed tracks
    pub card_bg: Hsla,
    pub card_bg_subtle: Hsla,
    pub card_bg_tinted: Hsla,
    pub hairline_border: Hsla,
    pub hairline_border_strong: Hsla,
    pub divider: Hsla,
    pub selected_row_bg: Hsla,
    pub selected_row_border: Hsla,
    pub selected_row_bar: Hsla,
    pub selected_card_border: Hsla,
    pub row_hover_bg: Hsla,
    pub menu_hover_bg: Hsla,
    pub danger_hover_bg: Hsla,
    pub recessed_track_bg: Hsla,
    pub recessed_dock_bg: Hsla,
    pub recessed_track_border: Hsla,
    pub pill_thumb_bg: Hsla,
    pub pill_thumb_border: Hsla,
    pub keycap_bg: Hsla,
    pub keycap_border: Hsla,
    pub back_pill_bg: Hsla,
    pub back_pill_border: Hsla,
    pub close_btn_bg: Hsla,
    pub close_btn_hover_bg: Hsla,

    // Accents, primary gradient CTA, switches, and status capsules
    pub accent_primary: Hsla,
    pub accent_text: Hsla,
    pub accent_soft_bg: Hsla,
    pub accent_soft_border: Hsla,
    pub accent_on_primary: Hsla,
    pub cta_grad_top: Hsla,
    pub cta_grad_bottom: Hsla,
    pub cta_border: Hsla,
    pub cta_shadow_color: Hsla,
    pub cta_inset_highlight: Hsla,
    pub toggle_on_bg: Hsla,
    pub toggle_off_bg: Hsla,
    pub toggle_knob_bg: Hsla,
    pub status_green_bg: Hsla,
    pub status_green_border: Hsla,
    pub status_green_dot: Hsla,
    pub status_green_text: Hsla,
    pub danger_text: Hsla,

    // Calibrated ink hierarchy
    pub text_strong: Hsla,
    pub text_body: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
}

impl GlassTokens {
    pub fn derive(palette: &ThemePalette, vibrancy: bool, has_custom_accent: bool) -> Self {
        let df = palette.dark_factor.clamp(0.0, 1.0);
        let white = rgba_u8(255, 255, 255, 1.0);
        let black = rgba_u8(0, 0, 0, 1.0);

        let light_shell_base = mix_rgb(white, palette.bg_window, 0.28);
        let light_island_base = mix_rgb(white, palette.bg_surface, 0.35);
        let dark_shell_base = palette.bg_window;
        let dark_island_base = palette.bg_surface;
        let dark_elevated_base = palette.bg_elevated;

        let shell_bg = lerp_hsla(
            with_alpha(light_shell_base, if vibrancy { 0.76 } else { 0.94 }),
            with_alpha(dark_shell_base, if vibrancy { 0.78 } else { 0.95 }),
            df,
        );
        let shell_border = with_alpha(white, lerp_f32(0.96, 0.16, df));
        let shell_inset_highlight = with_alpha(white, lerp_f32(0.92, 0.18, df));

        let island_left_bg = lerp_hsla(
            with_alpha(light_island_base, if vibrancy { 0.56 } else { 0.76 }),
            with_alpha(dark_island_base, if vibrancy { 0.66 } else { 0.82 }),
            df,
        );
        let island_left_border = with_alpha(white, lerp_f32(0.88, 0.11, df));
        let island_right_bg = lerp_hsla(
            with_alpha(light_island_base, if vibrancy { 0.80 } else { 0.92 }),
            with_alpha(dark_island_base, if vibrancy { 0.80 } else { 0.92 }),
            df,
        );
        let island_right_border = with_alpha(white, lerp_f32(0.94, 0.14, df));
        let island_compact_bg = lerp_hsla(
            with_alpha(light_island_base, if vibrancy { 0.62 } else { 0.80 }),
            with_alpha(dark_island_base, if vibrancy { 0.72 } else { 0.86 }),
            df,
        );
        let island_compact_border = with_alpha(white, lerp_f32(0.90, 0.12, df));

        let search_bg = lerp_hsla(
            with_alpha(white, if vibrancy { 0.84 } else { 0.92 }),
            with_alpha(palette.bg_input, 0.88),
            df,
        );
        let search_bg_focused = lerp_hsla(
            with_alpha(white, 0.96),
            with_alpha(dark_elevated_base, 0.96),
            df,
        );
        let search_border = with_alpha(white, lerp_f32(0.95, 0.14, df));
        let search_border_focused = with_alpha(palette.accent_blue, lerp_f32(0.70, 0.78, df));
        let search_focus_glow = with_alpha(palette.accent_blue, lerp_f32(0.14, 0.24, df));

        let tool_capsule_bg = lerp_hsla(
            with_alpha(white, if vibrancy { 0.72 } else { 0.84 }),
            with_alpha(dark_elevated_base, 0.76),
            df,
        );
        let tool_capsule_border = with_alpha(white, lerp_f32(0.92, 0.14, df));
        let popover_bg = lerp_hsla(
            with_alpha(white, if vibrancy { 0.96 } else { 0.985 }),
            with_alpha(dark_elevated_base, if vibrancy { 0.95 } else { 0.985 }),
            df,
        );
        let popover_border = lerp_hsla(rgba_u8(15, 23, 42, 0.10), with_alpha(white, 0.18), df);
        let sticker_bg = lerp_hsla(
            with_alpha(light_shell_base, if vibrancy { 0.82 } else { 0.94 }),
            with_alpha(dark_island_base, if vibrancy { 0.86 } else { 0.95 }),
            df,
        );
        let sticker_header_bg = lerp_hsla(
            with_alpha(white, 0.65),
            with_alpha(dark_elevated_base, 0.74),
            df,
        );
        let sticker_border = with_alpha(white, lerp_f32(0.96, 0.18, df));

        let card_bg = lerp_hsla(
            with_alpha(white, 0.96),
            with_alpha(dark_elevated_base, 0.90),
            df,
        );
        let card_bg_subtle = lerp_hsla(
            with_alpha(white, 0.66),
            with_alpha(dark_elevated_base, 0.56),
            df,
        );
        let card_bg_tinted = lerp_hsla(
            rgba_u8(243, 246, 251, 0.90),
            with_alpha(palette.bg_code, 0.86),
            df,
        );
        let hairline_border = lerp_hsla(with_alpha(black, 0.05), with_alpha(white, 0.08), df);
        let hairline_border_strong =
            lerp_hsla(with_alpha(black, 0.07), with_alpha(white, 0.12), df);
        let divider = lerp_hsla(with_alpha(black, 0.05), with_alpha(white, 0.07), df);

        let dark_selected_card = mix_rgb(dark_elevated_base, palette.accent_blue, 0.08);
        let selected_row_bg = lerp_hsla(
            with_alpha(white, 0.98),
            with_alpha(dark_selected_card, 0.96),
            df,
        );
        let selected_row_border = with_alpha(palette.accent_blue, lerp_f32(0.22, 0.38, df));
        let selected_row_bar = with_alpha(palette.accent_blue, 1.0);
        let selected_card_border = with_alpha(palette.accent_blue, lerp_f32(0.75, 0.72, df));
        let row_hover_bg = lerp_hsla(rgba_u8(15, 23, 42, 0.068), with_alpha(white, 0.09), df);
        let menu_hover_bg = lerp_hsla(rgba_u8(15, 23, 42, 0.085), with_alpha(white, 0.12), df);
        let danger_hover_bg = lerp_hsla(rgba_u8(255, 59, 48, 0.11), rgba_u8(255, 69, 58, 0.18), df);

        let recessed_track_bg = lerp_hsla(with_alpha(black, 0.05), with_alpha(black, 0.28), df);
        let recessed_dock_bg = lerp_hsla(with_alpha(black, 0.04), with_alpha(black, 0.24), df);
        let recessed_track_border = with_alpha(white, lerp_f32(0.65, 0.09, df));
        let dark_thumb_base = mix_rgb(dark_elevated_base, white, 0.12);
        let pill_thumb_bg = lerp_hsla(
            with_alpha(white, 0.98),
            with_alpha(dark_thumb_base, 0.96),
            df,
        );
        let pill_thumb_border = with_alpha(white, lerp_f32(1.0, 0.16, df));

        let keycap_bg = lerp_hsla(
            rgba_u8(243, 245, 250, 1.0),
            with_alpha(palette.bg_code, 0.92),
            df,
        );
        let keycap_border = hairline_border_strong;
        let back_pill_bg = lerp_hsla(
            with_alpha(white, 0.92),
            with_alpha(dark_elevated_base, 0.90),
            df,
        );
        let back_pill_border = with_alpha(white, lerp_f32(1.0, 0.16, df));
        let close_btn_bg = lerp_hsla(with_alpha(black, 0.05), with_alpha(white, 0.09), df);
        let close_btn_hover_bg = lerp_hsla(with_alpha(black, 0.10), with_alpha(white, 0.16), df);

        let accent_primary = palette.accent_blue;
        let accent_text = lerp_hsla(
            darken_rgb(accent_primary, 0.16),
            lighten_rgb(accent_primary, 0.18),
            df,
        );
        let accent_soft_bg = with_alpha(accent_primary, lerp_f32(0.12, 0.20, df));
        let accent_soft_border = with_alpha(accent_primary, lerp_f32(0.24, 0.36, df));

        let cta_grad_top = lighten_rgb(accent_primary, 0.145);
        let cta_grad_bottom = darken_rgb(accent_primary, 0.095);
        let cta_border = with_alpha(white, lerp_f32(0.32, 0.24, df));
        let cta_shadow_color =
            with_alpha(darken_rgb(accent_primary, 0.06), lerp_f32(0.34, 0.42, df));
        let cta_inset_highlight = with_alpha(white, lerp_f32(0.42, 0.30, df));

        let apple_green_light = rgba_u8(52, 199, 89, 1.0);
        let apple_green_dark = rgba_u8(48, 209, 88, 1.0);
        let toggle_on_bg = if has_custom_accent {
            accent_primary
        } else {
            lerp_hsla(apple_green_light, apple_green_dark, df)
        };
        let toggle_off_bg = lerp_hsla(with_alpha(black, 0.14), with_alpha(white, 0.18), df);
        let toggle_knob_bg = white;

        let status_green_bg = lerp_hsla(
            with_alpha(apple_green_light, 0.14),
            with_alpha(apple_green_dark, 0.18),
            df,
        );
        let status_green_border = lerp_hsla(
            with_alpha(apple_green_light, 0.22),
            with_alpha(apple_green_dark, 0.30),
            df,
        );
        let status_green_dot = lerp_hsla(rgba_u8(40, 167, 69, 1.0), apple_green_dark, df);
        let status_green_text =
            lerp_hsla(rgba_u8(30, 126, 52, 1.0), rgba_u8(110, 231, 183, 1.0), df);
        let danger_text = lerp_hsla(
            with_alpha(palette.accent_red, 0.92),
            with_alpha(lighten_rgb(palette.accent_red, 0.08), 0.96),
            df,
        );

        let ink = palette.text_primary;
        let text_strong = with_alpha(ink, 1.0);
        let text_body = with_alpha(ink, lerp_f32(0.84, 0.90, df));
        let text_secondary = with_alpha(ink, lerp_f32(0.56, 0.68, df));
        let text_muted = with_alpha(ink, lerp_f32(0.44, 0.54, df));
        let text_subtle = with_alpha(ink, lerp_f32(0.34, 0.42, df));

        Self {
            is_dark: palette.is_dark,
            dark_factor: df,
            shell_bg,
            shell_border,
            shell_inset_highlight,
            island_left_bg,
            island_left_border,
            island_right_bg,
            island_right_border,
            island_compact_bg,
            island_compact_border,
            search_bg,
            search_bg_focused,
            search_border,
            search_border_focused,
            search_focus_glow,
            tool_capsule_bg,
            tool_capsule_border,
            popover_bg,
            popover_border,
            sticker_bg,
            sticker_header_bg,
            sticker_border,
            card_bg,
            card_bg_subtle,
            card_bg_tinted,
            hairline_border,
            hairline_border_strong,
            divider,
            selected_row_bg,
            selected_row_border,
            selected_row_bar,
            selected_card_border,
            row_hover_bg,
            menu_hover_bg,
            danger_hover_bg,
            recessed_track_bg,
            recessed_dock_bg,
            recessed_track_border,
            pill_thumb_bg,
            pill_thumb_border,
            keycap_bg,
            keycap_border,
            back_pill_bg,
            back_pill_border,
            close_btn_bg,
            close_btn_hover_bg,
            accent_primary,
            accent_text,
            accent_soft_bg,
            accent_soft_border,
            accent_on_primary: palette.accent_on_primary,
            cta_grad_top,
            cta_grad_bottom,
            cta_border,
            cta_shadow_color,
            cta_inset_highlight,
            toggle_on_bg,
            toggle_off_bg,
            toggle_knob_bg,
            status_green_bg,
            status_green_border,
            status_green_dot,
            status_green_text,
            danger_text,
            text_strong,
            text_body,
            text_secondary,
            text_muted,
            text_subtle,
        }
    }
}

/// Caches the most recently derived [`ThemePalette`] and [`GlassTokens`] by [`ThemeSignature`]
/// so hot render paths pay zero recomputation cost between theme changes.
#[derive(Debug, Default)]
pub struct GlassTokensCache {
    last_sig: Option<ThemeSignature>,
    palette: Option<ThemePalette>,
    tokens: Option<GlassTokens>,
}

impl GlassTokensCache {
    pub const fn new() -> Self {
        Self {
            last_sig: None,
            palette: None,
            tokens: None,
        }
    }

    /// Returns cached `(ThemePalette, GlassTokens)` for `sig`, recomputing only when `sig` changes.
    pub fn get_or_derive(&mut self, sig: ThemeSignature) -> (ThemePalette, GlassTokens) {
        if self.last_sig == Some(sig)
            && let (Some(p), Some(t)) = (self.palette, self.tokens)
        {
            return (p, t);
        }
        let palette = ThemePalette::from_signature(sig);
        let tokens =
            GlassTokens::derive(&palette, sig.vibrancy_enabled, sig.custom_accent.is_some());
        self.last_sig = Some(sig);
        self.palette = Some(palette);
        self.tokens = Some(tokens);
        (palette, tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glass_tokens_cache_reuses_palette_for_matching_signature() {
        let mut cache = GlassTokensCache::new();
        let sig_dark = ThemeSignature {
            resolved_theme: ThemeId::ZedOneDark,
            system_is_dark: true,
            custom_surface: None,
            custom_accent: None,
            vibrancy_enabled: true,
        };
        let (p1, g1) = cache.get_or_derive(sig_dark);
        let (p2, g2) = cache.get_or_derive(sig_dark);
        assert!(p1.is_dark);
        assert_eq!(p1.bg_window, p2.bg_window);
        assert_eq!(g1.shell_bg, g2.shell_bg);

        let sig_light = ThemeSignature {
            resolved_theme: ThemeId::MinimalLight,
            system_is_dark: false,
            custom_surface: None,
            custom_accent: Some(RgbHex(0x475569)),
            vibrancy_enabled: true,
        };
        let (p3, g3) = cache.get_or_derive(sig_light);
        assert!(!p3.is_dark);
        assert_ne!(g3.shell_bg, g1.shell_bg);
    }
}
