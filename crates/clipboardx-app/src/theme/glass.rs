//! Parametric Apple Liquid Glass v2 material token derivation and reusable GPUI style builders.
//!
//! Derives all four optical glass layers (L0 shell, L1 floating islands, L2 search/tool capsules
//! and popovers, L3 elevated cards, selected rows, recessed tracks, and 3D gradient primary CTAs)
//! continuously from [`ThemePalette`]. Uses `palette.dark_factor` (`0.0..=1.0`) so 280ms
//! Light <-> Dark theme cross-fades interpolate smoothly without a midpoint snap.

use clipboardx_model::AppConfig;
use gpui_kit::{Background, BoxShadow, Hsla, Rgba, linear_color_stop, linear_gradient, point, px};

use super::{ThemePalette, lerp_f32, lerp_hsla};

/// Reusable style descriptor for circular liquid glass close/icon buttons (e.g. `26×26 r=999`).
#[derive(Clone, Copy, Debug)]
pub struct LiquidCloseButtonStyle {
    pub bg: Hsla,
    pub hover_bg: Hsla,
    pub icon_color: Hsla,
    pub icon_hover_color: Hsla,
    pub border_color: Hsla,
    pub size_px: f32,
    pub icon_size_px: f32,
}

/// Reusable style descriptor for Apple Liquid Glass `32×18` toggle switches.
#[derive(Clone, Copy, Debug)]
pub struct LiquidToggleStyle {
    pub track_bg: Hsla,
    pub knob_bg: Hsla,
    pub width_px: f32,
    pub height_px: f32,
    pub knob_size_px: f32,
    pub padding_px: f32,
}

/// Complete four-layer Apple Liquid Glass v2 material token set derived from a [`ThemePalette`].
#[derive(Clone, Copy, Debug)]
pub struct GlassTokens {
    pub is_dark: bool,
    pub dark_factor: f32,

    // --- L0: Main floating window shell ---
    pub shell_bg: Hsla,
    pub shell_border: Hsla,
    pub shell_inset_highlight: Hsla,

    // --- L1: Floating glass islands (left list / right preview / compact / settings sidebar) ---
    pub island_left_bg: Hsla,
    pub island_left_border: Hsla,
    pub island_right_bg: Hsla,
    pub island_right_border: Hsla,
    pub island_compact_bg: Hsla,
    pub island_compact_border: Hsla,

    // --- L2: Spotlight search capsule, tool capsule, popovers & desktop stickers ---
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

    // --- L3: Inner cards, hairlines, selected floating card, recessed tracks & thumbs ---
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

    // --- Semantic accents, 3D gradient primary CTA, toggles & status capsules ---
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

    // --- Calibrated ink hierarchy (matches Figma #111827 @ 1.0 / 0.84 / 0.56 / 0.44 / 0.34) ---
    pub text_strong: Hsla,
    pub text_body: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub text_subtle: Hsla,
}

impl GlassTokens {
    /// Derives the complete Liquid Glass v2 material palette from `palette`, `vibrancy`
    /// translucency tier, and whether a user custom accent `#HEX` is active.
    pub fn derive(palette: &ThemePalette, vibrancy: bool, has_custom_accent: bool) -> Self {
        let df = palette.dark_factor.clamp(0.0, 1.0);
        let white = rgba_u8(255, 255, 255, 1.0);
        let black = rgba_u8(0, 0, 0, 1.0);

        // Preserve subtle custom light surface tint (e.g. warm eye-care #F3F1EC) while keeping
        // Minimal Light crisp white optical glass.
        let light_shell_base = mix_rgb(white, palette.bg_window, 0.28);
        let light_island_base = mix_rgb(white, palette.bg_surface, 0.35);
        let dark_shell_base = palette.bg_window;
        let dark_island_base = palette.bg_surface;
        let dark_elevated_base = palette.bg_elevated;

        // L0 Main floating window shell
        let shell_alpha_light = if vibrancy { 0.76 } else { 0.94 };
        let shell_alpha_dark = if vibrancy { 0.78 } else { 0.95 };
        let shell_bg = lerp_hsla(
            with_alpha(light_shell_base, shell_alpha_light),
            with_alpha(dark_shell_base, shell_alpha_dark),
            df,
        );
        let shell_border = with_alpha(white, lerp_f32(0.96, 0.16, df));
        let shell_inset_highlight = with_alpha(white, lerp_f32(0.92, 0.18, df));

        // L1 Floating glass islands
        let left_alpha_light = if vibrancy { 0.56 } else { 0.76 };
        let left_alpha_dark = if vibrancy { 0.66 } else { 0.82 };
        let island_left_bg = lerp_hsla(
            with_alpha(light_island_base, left_alpha_light),
            with_alpha(dark_island_base, left_alpha_dark),
            df,
        );
        let island_left_border = with_alpha(white, lerp_f32(0.88, 0.11, df));

        let right_alpha_light = if vibrancy { 0.80 } else { 0.92 };
        let right_alpha_dark = if vibrancy { 0.80 } else { 0.92 };
        let island_right_bg = lerp_hsla(
            with_alpha(light_island_base, right_alpha_light),
            with_alpha(dark_island_base, right_alpha_dark),
            df,
        );
        let island_right_border = with_alpha(white, lerp_f32(0.94, 0.14, df));

        let compact_alpha_light = if vibrancy { 0.62 } else { 0.80 };
        let compact_alpha_dark = if vibrancy { 0.72 } else { 0.86 };
        let island_compact_bg = lerp_hsla(
            with_alpha(light_island_base, compact_alpha_light),
            with_alpha(dark_island_base, compact_alpha_dark),
            df,
        );
        let island_compact_border = with_alpha(white, lerp_f32(0.90, 0.12, df));

        // L2 Spotlight search capsule, tool capsule, popovers & desktop stickers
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

        // L3 Inner white cards, subtle option cards, hairlines & dividers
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

        // Selected floating list card & 3px mercury accent bar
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

        // Recessed pill tracks, action dock & sliding thumb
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

        // Keycaps, settings back pill & circular close buttons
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

        // Semantic accent text & soft pills (auto-derived for any custom accent HEX)
        let accent_primary = palette.accent_blue;
        let accent_text_light = darken_rgb(accent_primary, 0.16);
        let accent_text_dark = lighten_rgb(accent_primary, 0.18);
        let accent_text = lerp_hsla(accent_text_light, accent_text_dark, df);
        let accent_soft_bg = with_alpha(accent_primary, lerp_f32(0.12, 0.20, df));
        let accent_soft_border = with_alpha(accent_primary, lerp_f32(0.24, 0.36, df));

        // 3D gradient primary CTA derived automatically from current accent_blue
        // For Apple #007AFF this produces ~#2596FF -> #006EE6.
        let cta_grad_top = lighten_rgb(accent_primary, 0.145);
        let cta_grad_bottom = darken_rgb(accent_primary, 0.095);
        let cta_border = with_alpha(white, lerp_f32(0.32, 0.24, df));
        let cta_shadow_color =
            with_alpha(darken_rgb(accent_primary, 0.06), lerp_f32(0.34, 0.42, df));
        let cta_inset_highlight = with_alpha(white, lerp_f32(0.42, 0.30, df));

        // Toggle active color (decision §2.2): Apple Green #34C759/#30D158 by default,
        // automatically following custom accent when the user configures a custom accent HEX.
        let apple_green_light = rgba_u8(52, 199, 89, 1.0); // #34C759
        let apple_green_dark = rgba_u8(48, 209, 88, 1.0); // #30D158
        let toggle_on_bg = if has_custom_accent {
            accent_primary
        } else {
            lerp_hsla(apple_green_light, apple_green_dark, df)
        };
        let toggle_off_bg = lerp_hsla(with_alpha(black, 0.14), with_alpha(white, 0.18), df);
        let toggle_knob_bg = white;

        // Encrypted / healthy green status capsule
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

        // Ink transparency ladder anchored to palette.text_primary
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

    /// Convenience derivation reading `window_vibrancy` and `custom_accent_hex` from `AppConfig`.
    pub fn from_palette_and_config(palette: &ThemePalette, config: &AppConfig) -> Self {
        Self::derive(
            palette,
            config.window_vibrancy,
            config.custom_accent_hex.is_some(),
        )
    }

    /// Safe dual-layer ambient drop shadow + crisp 0.75px hairline contour + top specular inset
    /// highlight for the main floating window (Decision D-11).
    ///
    /// Maximum downward spread stays within `~40px < 52px` so Windows' `52px` transparent outer
    /// shadow margin never clips a single Gaussian tail pixel.
    pub fn window_glass_shadows(&self) -> Vec<BoxShadow> {
        let df = self.dark_factor;
        let deep_navy = rgba_u8(10, 26, 61, 1.0);
        let black = rgba_u8(0, 0, 0, 1.0);

        let ambient_color = lerp_hsla(with_alpha(deep_navy, 0.16), with_alpha(black, 0.44), df);
        let contact_color = lerp_hsla(with_alpha(deep_navy, 0.10), with_alpha(black, 0.30), df);
        let contour_color = lerp_hsla(with_alpha(black, 0.07), with_alpha(black, 0.34), df);

        vec![
            // Primary ambient lift: y(12) + blur(26) + spread(-4) = 34px (< 52px margin)
            BoxShadow {
                color: ambient_color,
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(26.0),
                spread_radius: px(-4.0),
                inset: false,
            },
            // Mid-range contact shadow for crisp elevation separation
            BoxShadow {
                color: contact_color,
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(9.0),
                spread_radius: px(-1.0),
                inset: false,
            },
            // Hairline outer contour (`DS(0,0,r=1,s=0.75)`)
            BoxShadow {
                color: contour_color,
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(1.0),
                spread_radius: px(0.75),
                inset: false,
            },
            // Top glass refraction inset highlight (`IS(0,1.5,r=2,s=0)`)
            BoxShadow {
                color: self.shell_inset_highlight,
                offset: point(px(0.0), px(1.5)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    }

    /// Subtle floating lift shadow for right preview / settings content glass islands.
    pub fn island_card_shadow(&self) -> Vec<BoxShadow> {
        let color = lerp_hsla(
            rgba_u8(10, 20, 46, 0.055),
            rgba_u8(0, 0, 0, 0.24),
            self.dark_factor,
        );
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(14.0),
            spread_radius: px(-4.0),
            inset: false,
        }]
    }

    /// Elevated floating shadow + top specular highlight for the active selected list row card.
    pub fn selected_row_shadow(&self) -> Vec<BoxShadow> {
        let df = self.dark_factor;
        let lift_color = lerp_hsla(
            with_alpha(self.accent_primary, 0.13),
            rgba_u8(0, 0, 0, 0.30),
            df,
        );
        let inset_color = rgba_u8(255, 255, 255, lerp_f32(0.90, 0.14, df));
        vec![
            BoxShadow {
                color: lift_color,
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(12.0),
                spread_radius: px(-3.0),
                inset: false,
            },
            BoxShadow {
                color: inset_color,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    }

    /// Subtle blue-tinted elevation shadow for selected option cards in Settings.
    pub fn selected_option_card_shadow(&self) -> Vec<BoxShadow> {
        let color = lerp_hsla(
            with_alpha(self.accent_primary, 0.12),
            with_alpha(self.accent_primary, 0.22),
            self.dark_factor,
        );
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(4.0)),
            blur_radius: px(10.0),
            spread_radius: px(-3.0),
            inset: false,
        }]
    }

    /// Spotlight search capsule shadow with optional focus ring glow.
    pub fn search_capsule_shadow(&self, focused: bool) -> Vec<BoxShadow> {
        let df = self.dark_factor;
        let mut shadows = vec![
            BoxShadow {
                color: lerp_hsla(rgba_u8(10, 20, 46, 0.06), rgba_u8(0, 0, 0, 0.24), df),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(10.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: rgba_u8(255, 255, 255, lerp_f32(0.85, 0.10, df)),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ];
        if focused {
            shadows.push(BoxShadow {
                color: self.search_focus_glow,
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(8.0),
                spread_radius: px(1.0),
                inset: false,
            });
        }
        shadows
    }

    /// Soft resting drop shadow for the top-right liquid tool capsule.
    pub fn tool_capsule_shadow(&self) -> Vec<BoxShadow> {
        let color = lerp_hsla(
            rgba_u8(0, 0, 0, 0.05),
            rgba_u8(0, 0, 0, 0.22),
            self.dark_factor,
        );
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(8.0),
            spread_radius: px(-2.0),
            inset: false,
        }]
    }

    /// Floating glass thumb shadow for sliding segmented controls (`LiquidPillSpring`).
    pub fn pill_thumb_shadow(&self) -> Vec<BoxShadow> {
        let df = self.dark_factor;
        vec![
            BoxShadow {
                color: lerp_hsla(rgba_u8(10, 31, 71, 0.11), rgba_u8(0, 0, 0, 0.34), df),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(-1.0),
                inset: false,
            },
            BoxShadow {
                color: rgba_u8(255, 255, 255, lerp_f32(0.95, 0.14, df)),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    }

    /// Vertical 180° 3D liquid gradient fill for primary CTA buttons (`Paste Now`, `Autofill`, `Save`).
    pub fn primary_cta_bg(&self) -> Background {
        vertical_gradient(self.cta_grad_top, self.cta_grad_bottom)
    }

    /// 3D elevation shadow + top specular inner rim for full-size primary CTA pills.
    pub fn primary_cta_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: self.cta_shadow_color,
                offset: point(px(0.0), px(5.0)),
                blur_radius: px(14.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: self.cta_inset_highlight,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    }

    /// Compact 3D elevation shadow for smaller settings primary action pills.
    pub fn primary_cta_compact_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow {
                color: with_alpha(self.cta_shadow_color, self.cta_shadow_color.a * 0.72),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(-1.0),
                inset: false,
            },
            BoxShadow {
                color: self.cta_inset_highlight,
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.0),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    }

    /// Elevated glass shadow for group popovers, context menus, tray menu & hover preview cards.
    pub fn popover_glass_shadow(&self) -> Vec<BoxShadow> {
        let df = self.dark_factor;
        vec![
            BoxShadow {
                color: lerp_hsla(rgba_u8(10, 26, 61, 0.18), rgba_u8(0, 0, 0, 0.44), df),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(28.0),
                spread_radius: px(-6.0),
                inset: false,
            },
            BoxShadow {
                color: lerp_hsla(rgba_u8(0, 0, 0, 0.06), rgba_u8(0, 0, 0, 0.24), df),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(6.0),
                spread_radius: px(0.0),
                inset: false,
            },
            BoxShadow {
                color: rgba_u8(255, 255, 255, lerp_f32(0.90, 0.16, df)),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    }

    /// Safe two-layer drop shadow tailored for desktop pin stickers (`PIN_WINDOW_MARGIN <= 16px`).
    pub fn sticker_glass_shadow(&self) -> Vec<BoxShadow> {
        let df = self.dark_factor;
        vec![
            BoxShadow {
                color: lerp_hsla(rgba_u8(10, 26, 61, 0.18), rgba_u8(0, 0, 0, 0.42), df),
                offset: point(px(0.0), px(4.0)),
                blur_radius: px(11.0),
                spread_radius: px(-1.0),
                inset: false,
            },
            BoxShadow {
                color: lerp_hsla(rgba_u8(0, 0, 0, 0.08), rgba_u8(0, 0, 0, 0.24), df),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Subtle drop shadow for the Settings sidebar `‹ Back to Panel` liquid pill.
    pub fn back_pill_shadow(&self) -> Vec<BoxShadow> {
        let color = lerp_hsla(
            rgba_u8(10, 26, 61, 0.07),
            rgba_u8(0, 0, 0, 0.26),
            self.dark_factor,
        );
        vec![BoxShadow {
            color,
            offset: point(px(0.0), px(2.0)),
            blur_radius: px(6.0),
            spread_radius: px(-1.0),
            inset: false,
        }]
    }

    /// Style descriptor for the unified circular liquid `×` close button (Settings & Stickers, D-07).
    pub fn liquid_close_button_style(&self) -> LiquidCloseButtonStyle {
        LiquidCloseButtonStyle {
            bg: self.close_btn_bg,
            hover_bg: self.close_btn_hover_bg,
            icon_color: self.text_secondary,
            icon_hover_color: self.text_strong,
            border_color: self.hairline_border,
            size_px: 26.0,
            icon_size_px: 11.0,
        }
    }

    /// Style descriptor for Apple Liquid Glass `32×18` toggle switches.
    pub fn liquid_toggle_style(&self, checked: bool) -> LiquidToggleStyle {
        LiquidToggleStyle {
            track_bg: if checked {
                self.toggle_on_bg
            } else {
                self.toggle_off_bg
            },
            knob_bg: self.toggle_knob_bg,
            width_px: 32.0,
            height_px: 18.0,
            knob_size_px: 14.0,
            padding_px: 2.0,
        }
    }
}

/// Top-level convenience helper matching [`GlassTokens::liquid_close_button_style`].
pub fn liquid_close_button_style(glass: &GlassTokens) -> LiquidCloseButtonStyle {
    glass.liquid_close_button_style()
}

/// Constructs a smooth 180° vertical linear gradient background (for CTAs, badges, and swatches).
pub fn vertical_gradient(top: Hsla, bottom: Hsla) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(top, 0.0),
        linear_color_stop(bottom, 1.0),
    )
}

/// Returns a copy of `color` with its alpha channel replaced by `alpha` clamped to `[0.0, 1.0]`.
pub fn with_alpha(color: Hsla, alpha: f32) -> Hsla {
    Hsla {
        a: alpha.clamp(0.0, 1.0),
        ..color
    }
}

/// Blends two colors in sRGB space while preserving `base`'s alpha.
pub fn mix_rgb(base: Hsla, target: Hsla, t: f32) -> Hsla {
    let p = t.clamp(0.0, 1.0);
    let a: Rgba = base.into();
    let b: Rgba = target.into();
    Rgba {
        r: lerp_f32(a.r, b.r, p),
        g: lerp_f32(a.g, b.g, p),
        b: lerp_f32(a.b, b.b, p),
        a: a.a,
    }
    .into()
}

/// Lightens `color` toward pure white by `amount` (`0.0..=1.0`), preserving alpha.
pub fn lighten_rgb(color: Hsla, amount: f32) -> Hsla {
    mix_rgb(color, rgba_u8(255, 255, 255, color.a), amount)
}

/// Darkens `color` toward pure black by `amount` (`0.0..=1.0`), preserving alpha.
pub fn darken_rgb(color: Hsla, amount: f32) -> Hsla {
    mix_rgb(color, rgba_u8(0, 0, 0, color.a), amount)
}

fn rgba_u8(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: a.clamp(0.0, 1.0),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use clipboardx_model::ThemeId;

    use super::*;

    #[test]
    fn glass_tokens_derive_distinct_light_dark_and_vibrancy_tiers() {
        let light_palette = ThemePalette::from_theme_id(ThemeId::MinimalLight);
        let dark_palette = ThemePalette::from_theme_id(ThemeId::ZedOneDark);

        let light_solid = light_palette.glass(false, false);
        let light_vibrant = light_palette.glass(true, false);
        let dark_solid = dark_palette.glass(false, false);
        let dark_vibrant = dark_palette.glass(true, false);

        assert!(light_solid.shell_bg.a > light_vibrant.shell_bg.a);
        assert!(dark_solid.shell_bg.a > dark_vibrant.shell_bg.a);
        assert!(light_vibrant.island_left_bg.a < light_vibrant.island_right_bg.a);
        assert!(light_vibrant.island_right_bg.a < light_vibrant.card_bg.a);
        assert!(light_solid.shell_border.a > 0.90);
        assert!(dark_solid.shell_border.a < 0.25);
        // Hover tints on light surfaces must darken (never white-on-white invisible hover).
        let light_row_hover: Rgba = light_vibrant.row_hover_bg.into();
        let light_menu_hover: Rgba = light_vibrant.menu_hover_bg.into();
        assert!(
            light_row_hover.r < 0.3 && light_row_hover.a >= 0.05,
            "light row hover must be visible against white/glass surfaces"
        );
        assert!(
            light_menu_hover.r < 0.3 && light_menu_hover.a >= 0.07,
            "light menu hover must be clearly visible on white popovers"
        );

        // Window glass shadows obey D-11 (< 52px downward extent) and include top inset highlight.
        let shadows = light_vibrant.window_glass_shadows();
        assert_eq!(shadows.len(), 4);
        assert!(shadows.iter().any(|s| s.inset));
        for s in shadows.iter().filter(|s| !s.inset) {
            let downward =
                f32::from(s.offset.y) + f32::from(s.blur_radius) + f32::from(s.spread_radius);
            assert!(
                downward < 44.0,
                "outer shadow extent {downward}px must stay safely inside 52px Windows margin"
            );
        }
    }

    #[test]
    fn toggle_uses_apple_green_by_default_and_follows_custom_accent() {
        let light = ThemePalette::from_theme_id(ThemeId::MinimalLight);
        let default_glass = light.glass(true, false);
        let default_rgba: Rgba = default_glass.toggle_on_bg.into();
        // Apple Green #34C759 -> g dominates r & b
        assert!(default_rgba.g > 0.72 && default_rgba.r < 0.30);

        let cfg = AppConfig {
            theme_mode: clipboardx_model::ThemeMode::AlwaysLight,
            custom_accent_hex: Some("#AF52DE".to_owned()),
            ..AppConfig::default()
        };
        let custom_palette =
            ThemePalette::resolve_for_config(&cfg, gpui_kit::WindowAppearance::Light);
        let custom_glass = custom_palette.glass_for_config(&cfg);
        assert_eq!(custom_glass.toggle_on_bg, custom_palette.accent_blue);

        // Primary CTA gradient is brighter at top than bottom.
        let top_rgba: Rgba = custom_glass.cta_grad_top.into();
        let bot_rgba: Rgba = custom_glass.cta_grad_bottom.into();
        let top_lum = top_rgba.r + top_rgba.g + top_rgba.b;
        let bot_lum = bot_rgba.r + bot_rgba.g + bot_rgba.b;
        assert!(top_lum > bot_lum);
    }

    #[test]
    fn theme_crossfade_interpolates_glass_tokens_continuously_without_midpoint_snap() {
        let light = ThemePalette::from_theme_id(ThemeId::MinimalLight);
        let dark = ThemePalette::from_theme_id(ThemeId::ZedOneDark);

        let before_mid = ThemePalette::lerp(&light, &dark, 0.48).glass(true, false);
        let after_mid = ThemePalette::lerp(&light, &dark, 0.52).glass(true, false);

        let delta_border = (before_mid.shell_border.a - after_mid.shell_border.a).abs();
        let delta_inset =
            (before_mid.shell_inset_highlight.a - after_mid.shell_inset_highlight.a).abs();
        assert!(
            delta_border < 0.08,
            "glass shell border snapped across midpoint: {delta_border}"
        );
        assert!(
            delta_inset < 0.08,
            "glass inset highlight snapped across midpoint: {delta_inset}"
        );
    }
}
