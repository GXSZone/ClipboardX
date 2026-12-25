//! Borderless tonal-layering color tokens, unified 24-bit sRGB color math, custom palette
//! derivation, and shared layout constants.

use serde::{Deserialize, Serialize};

use crate::BadgeTone;

/// Built-in high-contrast desktop theme identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeId {
    #[default]
    ZedOneDark,
    CatppuccinMocha,
    MinimalLight,
    CatppuccinLatte,
}

impl ThemeId {
    pub const ALL: &'static [Self] = &[
        Self::MinimalLight,
        Self::CatppuccinLatte,
        Self::ZedOneDark,
        Self::CatppuccinMocha,
    ];

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ZedOneDark => "One Dark",
            Self::CatppuccinMocha => "Mocha",
            Self::MinimalLight => "Main V2 Light",
            Self::CatppuccinLatte => "Latte",
        }
    }

    pub const fn is_dark(self) -> bool {
        matches!(self, Self::ZedOneDark | Self::CatppuccinMocha)
    }

    pub const fn tokens(self) -> ThemeTokens {
        match self {
            Self::ZedOneDark => ONE_DARK_TOKENS,
            Self::MinimalLight => MINIMAL_LIGHT_TOKENS,
            Self::CatppuccinMocha => CATPPUCCIN_MOCHA_TOKENS,
            Self::CatppuccinLatte => CATPPUCCIN_LATTE_TOKENS,
        }
    }
}

/// System/manual theme selection mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    AlwaysDark,
    AlwaysLight,
}

/// Visual material style for the native translucent glass backdrop on supported macOS releases.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum GlassStyle {
    /// Balanced frosted vibrancy (`NSVisualEffectMaterialPopover`).
    #[default]
    Regular,
    /// Clearer desktop-translucency material (`NSVisualEffectMaterialUnderWindowBackground`).
    Clear,
}

impl GlassStyle {
    pub const ALL: &'static [Self] = &[Self::Regular, Self::Clear];

    pub const fn i18n_key(self) -> &'static str {
        match self {
            Self::Regular => "settings.appearance.glass_style_regular",
            Self::Clear => "settings.appearance.glass_style_clear",
        }
    }
}

/// Desired native translucent glass backdrop geometry and material for the main panel.
///
/// Coordinates are in logical window pixels relative to the top-left of the GPUI content area
/// (`x`, `y`, `width`, `height`), matching the panel's rounded frame inside its shadow canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowGlassSpec {
    pub style: GlassStyle,
    pub dark: bool,
    pub rect: (f32, f32, f32, f32),
    pub corner_radius: f32,
}

/// Cache key identifying an active resolved theme configuration for zero-recompute token caching.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ThemeSignature {
    pub base_theme: ThemeId,
    pub custom_surface_hex: Option<String>,
    pub custom_accent_hex: Option<String>,
    pub window_vibrancy: bool,
}

/// Unified 24-bit sRGB color shared across theme tokens, custom color derivation, and screen
/// magnifier pixel grids.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct RgbColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl RgbColor {
    pub const WHITE: Self = Self::from_hex(0xFFFFFF);
    pub const INK: Self = Self::from_hex(0x0F172A);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xFF) as u8,
            g: ((hex >> 8) & 0xFF) as u8,
            b: (hex & 0xFF) as u8,
        }
    }

    pub const fn to_u32(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    /// Parses `#RRGGBB`, `RRGGBB`, or shorthand `#RGB` / `RGB` strings into an [`RgbColor`].
    pub fn parse_hex(raw: &str) -> Option<Self> {
        // Strip at most one leading '#' and require pure ASCII hex digits. `trim_start_matches('#')`
        // plus `from_str_radix` would silently accept malformed inputs such as "##123456" or
        // "+12345" (Rust's radix parser permits a leading '+').
        let cleaned = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
        if cleaned.is_empty() || !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        match cleaned.len() {
            6 => u32::from_str_radix(cleaned, 16).ok().map(Self::from_hex),
            3 => {
                let mut expanded = String::with_capacity(6);
                for ch in cleaned.chars() {
                    expanded.push(ch);
                    expanded.push(ch);
                }
                u32::from_str_radix(&expanded, 16).ok().map(Self::from_hex)
            }
            _ => None,
        }
    }

    /// Formats the color as an uppercase `#RRGGBB` string.
    pub fn to_hex_uppercase(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Formats the color as CSS `rgb(r, g, b)`.
    pub fn to_rgb_css(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }

    /// Fast integer luma (`0..=255`) for picking high-contrast reticle outlines.
    pub const fn luma_u8(self) -> u8 {
        ((299 * (self.r as u32) + 587 * (self.g as u32) + 114 * (self.b as u32)) / 1000) as u8
    }

    /// Computes standard WCAG 2.1 sRGB relative luminance in `[0.0, 1.0]`.
    pub fn relative_luminance(self) -> f64 {
        let lin = |u: u8| {
            let v = f64::from(u) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    /// Computes WCAG contrast ratio against `other` in `[1.0, 21.0]`.
    pub fn contrast_ratio(self, other: Self) -> f64 {
        let l1 = self.relative_luminance();
        let l2 = other.relative_luminance();
        (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
    }

    /// Returns `true` when this color is visually dark and pairs best with light foreground text.
    pub fn is_dark(self) -> bool {
        self.relative_luminance() < 0.28
    }

    /// Blends `self` toward `other` by `t` in `[0.0, 1.0]` in sRGB space.
    pub fn mix(self, other: Self, t: f32) -> Self {
        let p = t.clamp(0.0, 1.0);
        let blend = |a: u8, b: u8| -> u8 {
            ((f32::from(a) + (f32::from(b) - f32::from(a)) * p)
                .round()
                .clamp(0.0, 255.0)) as u8
        };
        Self::new(
            blend(self.r, other.r),
            blend(self.g, other.g),
            blend(self.b, other.b),
        )
    }

    /// Moves `self` along the line toward `pole` (`WHITE` or `INK`) by the smallest step that
    /// satisfies `min_ratio` against every surface in `surfaces`.
    pub fn nudge_for_contrast(self, surfaces: &[Self], pole: Self, min_ratio: f64) -> Self {
        let passes = |c: Self| surfaces.iter().all(|s| c.contrast_ratio(*s) >= min_ratio);
        if passes(self) {
            return self;
        }
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        for _ in 0..10 {
            let mid = (lo + hi) * 0.5;
            if passes(self.mix(pole, mid)) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        self.mix(pole, hi)
    }

    pub const fn as_rgba_f32(self, alpha: f32) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            alpha,
        ]
    }
}

/// Derived 5-step text ink ramp guaranteed to stay legible against both the window backdrop and
/// elevated card surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRamp {
    pub primary: RgbColor,
    pub secondary: RgbColor,
    pub tertiary: RgbColor,
    pub muted: RgbColor,
    pub placeholder: RgbColor,
}

impl TextRamp {
    /// Derives primary through placeholder text inks by blending the high-contrast pole toward
    /// `backdrop` and then nudging each tier until WCAG contrast floors hold against both
    /// `backdrop` and `card`.
    pub fn derive(backdrop: RgbColor, card: RgbColor, is_dark: bool) -> Self {
        let pole = if is_dark {
            RgbColor::WHITE
        } else {
            RgbColor::INK
        };
        let surfaces = [backdrop, card];
        let step = |toward_bg: f32, floor: f64| {
            pole.mix(backdrop, toward_bg)
                .nudge_for_contrast(&surfaces, pole, floor)
        };
        let tertiary = step(0.40, 4.5);
        Self {
            primary: step(0.06, 7.0),
            secondary: step(0.24, 5.5),
            tertiary,
            muted: tertiary,
            placeholder: step(0.56, 3.0),
        }
    }
}

/// Borderless four-tier tonal-layering color tokens for each desktop theme:
/// - `L0` (`bg_window`): pure seamless outer shell, left list plane, popovers, and sticker frames
/// - `L1` (`bg_surface`): right content island, segmented tracks, and sticker slots
/// - `L2` (`bg_subcard` / `bg_recessed`): white Bento subcards inside `L1`, or recessed inputs / row hover
/// - `L3` (`bg_selected`): borderless soft-blue selection highlight without vertical bars
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    pub bg_window: RgbColor,
    pub bg_surface: RgbColor,
    pub bg_subcard: RgbColor,
    pub bg_recessed: RgbColor,
    pub bg_control_secondary: RgbColor,
    pub bg_hover: RgbColor,
    pub bg_selected: RgbColor,
    pub bg_selected_keycap: RgbColor,
    pub bg_keycap: RgbColor,
    pub divider_subtle: RgbColor,
    pub toggle_off: RgbColor,
    pub scrollbar_track: RgbColor,
    pub scrollbar_thumb: RgbColor,
    pub text_primary: RgbColor,
    pub text_secondary: RgbColor,
    pub text_tertiary: RgbColor,
    pub text_muted: RgbColor,
    pub text_placeholder: RgbColor,
    pub accent_blue: RgbColor,
    pub accent_blue_soft: RgbColor,
    pub accent_blue_ink: RgbColor,
    pub accent_green: RgbColor,
    pub accent_green_soft: RgbColor,
    pub accent_green_ink: RgbColor,
    pub accent_amber: RgbColor,
    pub accent_amber_soft: RgbColor,
    pub accent_amber_ink: RgbColor,
    pub accent_purple: RgbColor,
    pub accent_purple_soft: RgbColor,
    pub accent_purple_ink: RgbColor,
    pub accent_red: RgbColor,
    pub accent_red_soft: RgbColor,
    pub accent_red_ink: RgbColor,
    pub accent_on_primary: RgbColor,
    pub shadow_primary_alpha: u8,
    pub shadow_tight_alpha: u8,
}

impl ThemeTokens {
    /// Derives a cohesive borderless 4-level tonal palette when the user supplies a custom
    /// panel surface color and/or custom accent color (`#RRGGBB`). Returns `(tokens, is_dark)`.
    pub fn with_custom_colors(
        mut self,
        base_is_dark: bool,
        custom_surface_hex: Option<&str>,
        custom_accent_hex: Option<&str>,
    ) -> (Self, bool) {
        let surface_opt = custom_surface_hex.and_then(RgbColor::parse_hex);
        let accent_opt = custom_accent_hex.and_then(RgbColor::parse_hex);
        let is_dark = surface_opt.map_or(base_is_dark, RgbColor::is_dark);

        if let Some(surface) = surface_opt {
            if is_dark {
                let white = RgbColor::from_hex(0xFFFFFF);
                self.bg_window = surface;
                self.bg_surface = surface.mix(white, 0.055);
                self.bg_subcard = surface.mix(white, 0.105);
                self.bg_recessed = surface.mix(white, 0.075);
                self.bg_hover = surface.mix(white, 0.12);
                self.bg_control_secondary = surface.mix(white, 0.145);
                self.bg_keycap = surface.mix(white, 0.13);
                self.divider_subtle = surface.mix(white, 0.15);
                self.toggle_off = surface.mix(white, 0.22);
                self.scrollbar_track = self.bg_recessed;
                self.scrollbar_thumb = self.toggle_off;
                self.text_primary = RgbColor::from_hex(0xF1F4F9);
                self.text_secondary = RgbColor::from_hex(0xCBD5E1);
                self.text_tertiary = RgbColor::from_hex(0x94A3B8);
                self.text_muted = RgbColor::from_hex(0x94A3B8);
                self.text_placeholder = RgbColor::from_hex(0x64748B);
                self.accent_green = RgbColor::from_hex(0x22C55E);
                self.accent_green_soft = surface.mix(self.accent_green, 0.20);
                self.accent_green_ink = RgbColor::from_hex(0x86EFAC);
                self.accent_amber = RgbColor::from_hex(0xF59E0B);
                self.accent_amber_soft = surface.mix(self.accent_amber, 0.20);
                self.accent_amber_ink = RgbColor::from_hex(0xFCD34D);
                self.accent_purple = RgbColor::from_hex(0xA78BFA);
                self.accent_purple_soft = surface.mix(self.accent_purple, 0.22);
                self.accent_purple_ink = RgbColor::from_hex(0xDDD6FE);
                self.accent_red = RgbColor::from_hex(0xEF4444);
                self.accent_red_soft = surface.mix(self.accent_red, 0.20);
                self.accent_red_ink = RgbColor::from_hex(0xFCA5A5);
                self.shadow_primary_alpha = 102;
                self.shadow_tight_alpha = 41;
            } else {
                let win = surface;
                let ink = RgbColor::from_hex(0x0F172A);
                let white = RgbColor::from_hex(0xFFFFFF);
                let island = win.mix(ink, 0.036);
                let subcard = if win.relative_luminance() > 0.96 {
                    white
                } else {
                    win.mix(white, 0.72)
                };
                let recessed = win.mix(ink, 0.045);
                let secondary = win.mix(ink, 0.068);
                self.bg_window = win;
                self.bg_surface = island;
                self.bg_subcard = subcard;
                self.bg_recessed = recessed;
                self.bg_hover = recessed;
                self.bg_control_secondary = secondary;
                self.bg_keycap = win.mix(ink, 0.055);
                self.divider_subtle = RgbColor::from_hex(0xCBD5E1);
                self.toggle_off = RgbColor::from_hex(0xCBD5E1);
                self.scrollbar_track = self.bg_keycap;
                self.scrollbar_thumb = self.toggle_off;
                self.text_primary = ink;
                self.text_secondary = RgbColor::from_hex(0x475569);
                self.text_tertiary = RgbColor::from_hex(0x475569);
                self.text_muted = RgbColor::from_hex(0x64748B);
                self.text_placeholder = RgbColor::from_hex(0x94A3B8);
                self.accent_green = RgbColor::from_hex(0x16A34A);
                self.accent_green_soft = win.mix(self.accent_green, 0.13);
                self.accent_green_ink = RgbColor::from_hex(0x15803D);
                self.accent_amber = RgbColor::from_hex(0xD97706);
                self.accent_amber_soft = win.mix(self.accent_amber, 0.15);
                self.accent_amber_ink = RgbColor::from_hex(0xB45309);
                self.accent_purple = RgbColor::from_hex(0x7C3AED);
                self.accent_purple_soft = win.mix(self.accent_purple, 0.12);
                self.accent_purple_ink = RgbColor::from_hex(0x6D28D9);
                self.accent_red = RgbColor::from_hex(0xDC2626);
                self.accent_red_soft = win.mix(self.accent_red, 0.12);
                self.accent_red_ink = RgbColor::from_hex(0xB91C1C);
                self.shadow_primary_alpha = 61;
                self.shadow_tight_alpha = 26;
            }
        }

        if surface_opt.is_some() || accent_opt.is_some() {
            let accent = accent_opt.unwrap_or(self.accent_blue);
            self.accent_blue = accent;
            self.accent_blue_soft = if is_dark {
                self.bg_window.mix(accent, 0.22)
            } else {
                self.bg_window.mix(accent, 0.11)
            };
            self.accent_blue_ink = if is_dark {
                accent.mix(RgbColor::from_hex(0xFFFFFF), 0.45)
            } else {
                accent
            };
            self.bg_selected = if is_dark {
                self.bg_surface.mix(accent, 0.22)
            } else {
                self.bg_window.mix(accent, 0.10)
            };
            self.bg_selected_keycap = if is_dark {
                self.bg_surface.mix(accent, 0.34)
            } else {
                self.bg_window.mix(accent, 0.18)
            };
            let white = RgbColor::from_hex(0xFFFFFF);
            let dark_ink = RgbColor::from_hex(0x0F172A);
            self.accent_on_primary =
                if accent.contrast_ratio(white) >= accent.contrast_ratio(dark_ink) {
                    white
                } else {
                    dark_ink
                };
        }

        (self, is_dark)
    }

    /// Computes vibrant yet WCAG-accessible `(background, foreground)` RGB pairs for classic
    /// `26x26` type badge tiles across both light and dark themes (including custom surface/accent
    /// palettes).
    ///
    /// Compared with ultra-soft row highlights (`accent_*_soft`), classic tiles carry higher
    /// chromatic presence and remain visually distinct from both `bg_window` and `bg_selected`
    /// while preserving `>= 4.5:1` foreground contrast.
    pub fn classic_badge_colors(&self, is_dark: bool, tone: BadgeTone) -> (RgbColor, RgbColor) {
        let white = RgbColor::from_hex(0xFFFFFF);
        let dark_ink = RgbColor::from_hex(0x0F172A);
        let vivid_pair =
            |soft: RgbColor, accent: RgbColor, ink: RgbColor| -> (RgbColor, RgbColor) {
                if is_dark {
                    let bg = self.bg_window.mix(accent, 0.24);
                    let mut fg = ink.mix(white, 0.18);
                    if fg.contrast_ratio(bg) < 4.5 {
                        fg = white;
                    }
                    (bg, fg)
                } else {
                    let bg = soft.mix(accent, 0.16);
                    let mut fg = ink.mix(self.text_primary, 0.28);
                    if fg.contrast_ratio(bg) < 4.5 {
                        fg = dark_ink;
                    }
                    (bg, fg)
                }
            };

        match tone {
            BadgeTone::Purple => vivid_pair(
                self.accent_purple_soft,
                self.accent_purple,
                self.accent_purple_ink,
            ),
            BadgeTone::Green => vivid_pair(
                self.accent_green_soft,
                self.accent_green,
                self.accent_green_ink,
            ),
            BadgeTone::Amber => vivid_pair(
                self.accent_amber_soft,
                self.accent_amber,
                self.accent_amber_ink,
            ),
            BadgeTone::Blue => vivid_pair(
                self.accent_blue_soft,
                self.accent_blue,
                self.accent_blue_ink,
            ),
            BadgeTone::Red => {
                vivid_pair(self.accent_red_soft, self.accent_red, self.accent_red_ink)
            }
            BadgeTone::Ink => {
                if is_dark {
                    (RgbColor::from_hex(0x0B1220), RgbColor::from_hex(0xF8FAFC))
                } else {
                    (RgbColor::from_hex(0x1E293B), white)
                }
            }
            BadgeTone::Slate => {
                if is_dark {
                    (self.bg_control_secondary, self.text_primary)
                } else {
                    (
                        self.bg_keycap.mix(self.text_secondary, 0.08),
                        self.text_primary,
                    )
                }
            }
        }
    }
}

/// Color tokens for the default dark theme (`One Dark`), homologously mapped across L0..L3.
pub const ONE_DARK_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbColor::from_hex(0x161920),
    bg_surface: RgbColor::from_hex(0x1D212B),
    bg_subcard: RgbColor::from_hex(0x222733),
    bg_recessed: RgbColor::from_hex(0x242936),
    bg_control_secondary: RgbColor::from_hex(0x2B313E),
    bg_hover: RgbColor::from_hex(0x2A3140),
    bg_selected: RgbColor::from_hex(0x1E3356),
    bg_selected_keycap: RgbColor::from_hex(0x2B436B),
    bg_keycap: RgbColor::from_hex(0x2E3545),
    divider_subtle: RgbColor::from_hex(0x334155),
    toggle_off: RgbColor::from_hex(0x394150),
    scrollbar_track: RgbColor::from_hex(0x242936),
    scrollbar_thumb: RgbColor::from_hex(0x394150),
    text_primary: RgbColor::from_hex(0xF1F4F9),
    text_secondary: RgbColor::from_hex(0xCBD5E1),
    text_tertiary: RgbColor::from_hex(0x94A3B8),
    text_muted: RgbColor::from_hex(0x94A3B8),
    text_placeholder: RgbColor::from_hex(0x64748B),
    accent_blue: RgbColor::from_hex(0x3B82F6),
    accent_blue_soft: RgbColor::from_hex(0x1E3356),
    accent_blue_ink: RgbColor::from_hex(0x93C5FD),
    accent_green: RgbColor::from_hex(0x22C55E),
    accent_green_soft: RgbColor::from_hex(0x143322),
    accent_green_ink: RgbColor::from_hex(0x86EFAC),
    accent_amber: RgbColor::from_hex(0xF59E0B),
    accent_amber_soft: RgbColor::from_hex(0x3B2A12),
    accent_amber_ink: RgbColor::from_hex(0xFCD34D),
    accent_purple: RgbColor::from_hex(0xA78BFA),
    accent_purple_soft: RgbColor::from_hex(0x2B204A),
    accent_purple_ink: RgbColor::from_hex(0xDDD6FE),
    accent_red: RgbColor::from_hex(0xEF4444),
    accent_red_soft: RgbColor::from_hex(0x3D191B),
    accent_red_ink: RgbColor::from_hex(0xFCA5A5),
    accent_on_primary: RgbColor::from_hex(0xFFFFFF),
    shadow_primary_alpha: 102,
    shadow_tight_alpha: 41,
};

/// Color tokens for the primary light theme (`Minimal Light`).
pub const MINIMAL_LIGHT_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbColor::from_hex(0xFFFFFF),
    bg_surface: RgbColor::from_hex(0xF5F7FB),
    bg_subcard: RgbColor::from_hex(0xFFFFFF),
    bg_recessed: RgbColor::from_hex(0xF3F6FA),
    bg_control_secondary: RgbColor::from_hex(0xEFF2F7),
    bg_hover: RgbColor::from_hex(0xF3F6FA),
    bg_selected: RgbColor::from_hex(0xE8F1FF),
    bg_selected_keycap: RgbColor::from_hex(0xD6E6FF),
    bg_keycap: RgbColor::from_hex(0xF1F5F9),
    divider_subtle: RgbColor::from_hex(0xCBD5E1),
    toggle_off: RgbColor::from_hex(0xCBD5E1),
    scrollbar_track: RgbColor::from_hex(0xE5EAF2),
    scrollbar_thumb: RgbColor::from_hex(0xCBD5E1),
    text_primary: RgbColor::from_hex(0x0F172A),
    text_secondary: RgbColor::from_hex(0x475569),
    text_tertiary: RgbColor::from_hex(0x475569),
    text_muted: RgbColor::from_hex(0x64748B),
    text_placeholder: RgbColor::from_hex(0x94A3B8),
    accent_blue: RgbColor::from_hex(0x2563EB),
    accent_blue_soft: RgbColor::from_hex(0xE8F1FF),
    accent_blue_ink: RgbColor::from_hex(0x2563EB),
    accent_green: RgbColor::from_hex(0x16A34A),
    accent_green_soft: RgbColor::from_hex(0xE6F7ED),
    accent_green_ink: RgbColor::from_hex(0x15803D),
    accent_amber: RgbColor::from_hex(0xD97706),
    accent_amber_soft: RgbColor::from_hex(0xFEF3DC),
    accent_amber_ink: RgbColor::from_hex(0xB45309),
    accent_purple: RgbColor::from_hex(0x7C3AED),
    accent_purple_soft: RgbColor::from_hex(0xF1EAFF),
    accent_purple_ink: RgbColor::from_hex(0x6D28D9),
    accent_red: RgbColor::from_hex(0xDC2626),
    accent_red_soft: RgbColor::from_hex(0xFEECEB),
    accent_red_ink: RgbColor::from_hex(0xB91C1C),
    accent_on_primary: RgbColor::from_hex(0xFFFFFF),
    shadow_primary_alpha: 61,
    shadow_tight_alpha: 26,
};

/// Soft dark theme: `Catppuccin Mocha`, homologously mapped across L0..L3.
pub const CATPPUCCIN_MOCHA_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbColor::from_hex(0x1E1E2E),
    bg_surface: RgbColor::from_hex(0x24273A),
    bg_subcard: RgbColor::from_hex(0x313244),
    bg_recessed: RgbColor::from_hex(0x282B3E),
    bg_control_secondary: RgbColor::from_hex(0x3B3E54),
    bg_hover: RgbColor::from_hex(0x30344B),
    bg_selected: RgbColor::from_hex(0x363A59),
    bg_selected_keycap: RgbColor::from_hex(0x454A70),
    bg_keycap: RgbColor::from_hex(0x36394E),
    divider_subtle: RgbColor::from_hex(0x45475A),
    toggle_off: RgbColor::from_hex(0x45475A),
    scrollbar_track: RgbColor::from_hex(0x282B3E),
    scrollbar_thumb: RgbColor::from_hex(0x45475A),
    text_primary: RgbColor::from_hex(0xCDD6F4),
    text_secondary: RgbColor::from_hex(0xBAC2DE),
    text_tertiary: RgbColor::from_hex(0xA6ADC8),
    text_muted: RgbColor::from_hex(0x9399B2),
    text_placeholder: RgbColor::from_hex(0x6C7086),
    accent_blue: RgbColor::from_hex(0x89B4FA),
    accent_blue_soft: RgbColor::from_hex(0x2A324B),
    accent_blue_ink: RgbColor::from_hex(0xB4D0FB),
    accent_green: RgbColor::from_hex(0xA6E3A1),
    accent_green_soft: RgbColor::from_hex(0x23382C),
    accent_green_ink: RgbColor::from_hex(0xA6E3A1),
    accent_amber: RgbColor::from_hex(0xF9E2AF),
    accent_amber_soft: RgbColor::from_hex(0x3A3222),
    accent_amber_ink: RgbColor::from_hex(0xF9E2AF),
    accent_purple: RgbColor::from_hex(0xCBA6F7),
    accent_purple_soft: RgbColor::from_hex(0x352B49),
    accent_purple_ink: RgbColor::from_hex(0xDFC7FA),
    accent_red: RgbColor::from_hex(0xF38BA8),
    accent_red_soft: RgbColor::from_hex(0x3E2635),
    accent_red_ink: RgbColor::from_hex(0xF7B0C4),
    accent_on_primary: RgbColor::from_hex(0x11111B),
    shadow_primary_alpha: 102,
    shadow_tight_alpha: 41,
};

/// Warm light theme: `Catppuccin Latte`, homologously mapped across L0..L3.
pub const CATPPUCCIN_LATTE_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbColor::from_hex(0xFCFCFE),
    bg_surface: RgbColor::from_hex(0xF1F3F8),
    bg_subcard: RgbColor::from_hex(0xFFFFFF),
    bg_recessed: RgbColor::from_hex(0xEFF1F6),
    bg_control_secondary: RgbColor::from_hex(0xE6E9F0),
    bg_hover: RgbColor::from_hex(0xEFF1F6),
    bg_selected: RgbColor::from_hex(0xE4ECFE),
    bg_selected_keycap: RgbColor::from_hex(0xD2E0FD),
    bg_keycap: RgbColor::from_hex(0xECEEF4),
    divider_subtle: RgbColor::from_hex(0xCCD0DA),
    toggle_off: RgbColor::from_hex(0xBCC0CC),
    scrollbar_track: RgbColor::from_hex(0xE2E5EE),
    scrollbar_thumb: RgbColor::from_hex(0xBCC0CC),
    text_primary: RgbColor::from_hex(0x4C4F69),
    text_secondary: RgbColor::from_hex(0x5C5F77),
    text_tertiary: RgbColor::from_hex(0x66697F),
    text_muted: RgbColor::from_hex(0x7E8296),
    text_placeholder: RgbColor::from_hex(0x9CA0B0),
    accent_blue: RgbColor::from_hex(0x1E66F5),
    accent_blue_soft: RgbColor::from_hex(0xDCE6FD),
    accent_blue_ink: RgbColor::from_hex(0x1E66F5),
    accent_green: RgbColor::from_hex(0x40A02B),
    accent_green_soft: RgbColor::from_hex(0xDDF4D9),
    accent_green_ink: RgbColor::from_hex(0x2D7A1E),
    accent_amber: RgbColor::from_hex(0xDF8E1D),
    accent_amber_soft: RgbColor::from_hex(0xFCECD4),
    accent_amber_ink: RgbColor::from_hex(0xAD6B0E),
    accent_purple: RgbColor::from_hex(0x8839EF),
    accent_purple_soft: RgbColor::from_hex(0xEDE0FD),
    accent_purple_ink: RgbColor::from_hex(0x7226D8),
    accent_red: RgbColor::from_hex(0xD20F39),
    accent_red_soft: RgbColor::from_hex(0xFADCE3),
    accent_red_ink: RgbColor::from_hex(0xB10C30),
    accent_on_primary: RgbColor::from_hex(0xFFFFFF),
    shadow_primary_alpha: 71,
    shadow_tight_alpha: 34,
};

/// Integer typography ladder shared across every panel, card, list row, and popover.
pub struct DsType;

impl DsType {
    pub const DISPLAY_PX: f32 = 18.0;
    pub const DISPLAY_LH: f32 = 24.0;
    pub const TITLE_PX: f32 = 14.0;
    pub const TITLE_LH: f32 = 20.0;
    pub const BODY_PX: f32 = 12.0;
    pub const BODY_LH: f32 = 16.0;
    pub const MONO_BODY_PX: f32 = 11.0;
    pub const MONO_BODY_LH: f32 = 16.0;
    pub const SUB_PX: f32 = 11.0;
    pub const SUB_LH: f32 = 16.0;
    pub const CAPTION_PX: f32 = 10.0;
    pub const CAPTION_LH: f32 = 13.0;
    pub const MONO_CAPTION_PX: f32 = 10.0;
    pub const MONO_CAPTION_LH: f32 = 14.0;
    pub const MICRO_PX: f32 = 9.0;
    pub const MICRO_LH: f32 = 12.0;
}

/// Integer corner-radius ladder for zero-border tonal containers and controls.
pub struct DsRadius;

impl DsRadius {
    pub const KEYCAP: f32 = 4.0;
    pub const MICRO_BTN: f32 = 5.0;
    pub const PILL: f32 = 6.0;
    pub const CONTROL: f32 = 7.0;
    pub const ROW: f32 = 8.0;
    pub const CARD: f32 = 10.0;
    pub const PANEL: f32 = 12.0;
    pub const WINDOW: f32 = 16.0;
}

/// Shared pixel dimensions and timing constants for the desktop UI.
pub struct LayoutSpec;

impl LayoutSpec {
    pub const WINDOW_DUAL_WIDTH: f32 = 732.0;
    pub const WINDOW_DUAL_MIN_WIDTH: f32 = 640.0;
    pub const WINDOW_SLIM_WIDTH: f32 = 300.0;
    pub const WINDOW_SLIM_MIN_WIDTH: f32 = 288.0;
    pub const WINDOW_HEIGHT: f32 = 440.0;
    pub const WINDOW_RADIUS: f32 = DsRadius::WINDOW;

    pub const POPOVER_RADIUS: f32 = DsRadius::PANEL;
    pub const MODAL_RADIUS: f32 = 14.0;
    pub const STICKER_RADIUS: f32 = 13.0;
    pub const STICKER_SLOT_RADIUS: f32 = 9.0;

    pub const TOPBAR_HEIGHT: f32 = 26.0;
    pub const FILTER_STRIP_HEIGHT: f32 = 26.0;
    pub const FOOTER_HEIGHT: f32 = 18.0;

    pub const LEFT_LIST_WIDTH: f32 = 280.0;
    pub const DUAL_COLUMN_GAP: f32 = 10.0;
    pub const RIGHT_PREVIEW_WIDTH: f32 = 422.0;
    pub const RIGHT_SURFACE_RADIUS: f32 = DsRadius::PANEL;
    pub const SUBCARD_RADIUS: f32 = DsRadius::CARD;

    pub const LIST_ROW_HEIGHT: f32 = 46.0;
    pub const LIST_ROW_COMPACT_SINGLE_HEIGHT: f32 = 31.0;
    pub const LIST_ROW_GAP: f32 = 2.0;
    pub const LIST_ROW_COMPACT_GAP: f32 = 2.5;
    pub const IMAGE_THUMB_HEIGHT: f32 = 26.0;
    pub const LIST_ROW_RADIUS: f32 = DsRadius::ROW;
    pub const LIST_ROW_COMPACT_RADIUS: f32 = DsRadius::CONTROL;
    pub const TYPE_BADGE_SIZE: f32 = 26.0;
    pub const TYPE_BADGE_RADIUS: f32 = DsRadius::CONTROL;

    pub const SETTINGS_NAV_WIDTH: f32 = 168.0;
    pub const SETTINGS_CARD_RADIUS: f32 = DsRadius::CARD;
    pub const SETTINGS_CLOSE_BTN_SIZE: f32 = 26.0;
    pub const SETTINGS_CLOSE_BTN_RADIUS: f32 = DsRadius::CONTROL;

    pub const TOGGLE_WIDTH: f32 = 30.0;
    pub const TOGGLE_HEIGHT: f32 = 17.0;
    pub const TOGGLE_KNOB_SIZE: f32 = 13.0;

    pub const ACTION_DOCK_HEIGHT: f32 = 26.0;
    pub const ACTION_DOCK_RADIUS: f32 = DsRadius::CONTROL;
    pub const ACTION_DOCK_TIER_COMPACT_MAX: f32 = 372.0;
    pub const ACTION_DOCK_TIER_WIDE_MIN: f32 = 500.0;

    pub const COLLAPSE_DURATION_MS: u64 = 180;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_themes_have_distinct_four_level_tonal_hierarchy() {
        for id in ThemeId::ALL {
            let t = id.tokens();
            assert_ne!(t.bg_window, t.bg_surface, "L0 vs L1 collision in {id:?}");
            assert_ne!(
                t.bg_surface, t.bg_subcard,
                "L1 vs L2 subcard collision in {id:?}"
            );
            assert_ne!(
                t.bg_window, t.bg_recessed,
                "L0 vs L2 recessed collision in {id:?}"
            );
            assert_ne!(
                t.bg_surface, t.bg_control_secondary,
                "L1 vs secondary control collision in {id:?}"
            );
            assert_ne!(
                t.bg_window, t.bg_selected,
                "L0 vs L3 selected collision in {id:?}"
            );
            assert_ne!(t.text_primary, t.bg_surface);
            assert_ne!(t.text_primary, t.bg_subcard);
            let ratio = t.accent_blue.contrast_ratio(t.accent_on_primary);
            assert!(
                ratio >= 3.6,
                "primary CTA contrast too low for {id:?}: {ratio:.2}"
            );
        }
        assert_eq!(MINIMAL_LIGHT_TOKENS.bg_window, RgbColor::from_hex(0xFFFFFF));
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.bg_surface,
            RgbColor::from_hex(0xF5F7FB)
        );
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.bg_subcard,
            RgbColor::from_hex(0xFFFFFF)
        );
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.bg_recessed,
            RgbColor::from_hex(0xF3F6FA)
        );
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.bg_control_secondary,
            RgbColor::from_hex(0xEFF2F7)
        );
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.bg_selected,
            RgbColor::from_hex(0xE8F1FF)
        );
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.accent_green,
            RgbColor::from_hex(0x16A34A)
        );
        assert_eq!(
            MINIMAL_LIGHT_TOKENS.toggle_off,
            RgbColor::from_hex(0xCBD5E1)
        );
    }

    #[test]
    fn custom_surface_and_accent_derive_accessible_tonal_hierarchy() {
        assert_eq!(
            RgbColor::parse_hex("#f3f1ec"),
            Some(RgbColor::from_hex(0xF3F1EC))
        );
        assert_eq!(
            RgbColor::parse_hex("abc"),
            Some(RgbColor::from_hex(0xAABBCC))
        );
        assert!(RgbColor::parse_hex("not-hex").is_none());
        // Malformed inputs must be rejected, not silently reinterpreted via radix parsing.
        assert!(RgbColor::parse_hex("+12345").is_none());
        assert!(RgbColor::parse_hex("##123456").is_none());
        assert!(RgbColor::parse_hex("#+12345").is_none());
        assert!(RgbColor::parse_hex("#12 345").is_none());
        assert_eq!(
            RgbColor::parse_hex("  #123456  "),
            Some(RgbColor::from_hex(0x123456))
        );
        assert_eq!(
            RgbColor::parse_hex("#abc"),
            Some(RgbColor::from_hex(0xAABBCC))
        );

        let (light_tokens, light_dark) =
            MINIMAL_LIGHT_TOKENS.with_custom_colors(false, Some("#F3F1EC"), Some("#475569"));
        assert!(!light_dark);
        assert_eq!(light_tokens.bg_window, RgbColor::from_hex(0xF3F1EC));
        assert_ne!(light_tokens.bg_window, light_tokens.bg_surface);
        assert_ne!(light_tokens.bg_surface, light_tokens.bg_subcard);
        assert_eq!(light_tokens.accent_blue, RgbColor::from_hex(0x475569));
        assert_eq!(light_tokens.accent_on_primary, RgbColor::from_hex(0xFFFFFF));

        let (dark_tokens, is_dark) =
            ONE_DARK_TOKENS.with_custom_colors(true, Some("#1C1E24"), Some("#FACC15"));
        assert!(is_dark);
        assert_eq!(dark_tokens.bg_window, RgbColor::from_hex(0x1C1E24));
        assert_ne!(dark_tokens.bg_window, dark_tokens.bg_surface);
        assert_ne!(dark_tokens.bg_surface, dark_tokens.bg_subcard);
        assert_eq!(dark_tokens.accent_on_primary, RgbColor::from_hex(0x0F172A));
    }

    #[test]
    fn property_classic_badge_colors_meet_wcag_aa_and_stay_distinct_from_selected_rows() {
        for &id in ThemeId::ALL {
            let tokens = id.tokens();
            let is_dark = id.is_dark();
            for &tone in BadgeTone::ALL {
                let (bg, fg) = tokens.classic_badge_colors(is_dark, tone);
                let ratio = fg.contrast_ratio(bg);
                assert!(
                    ratio >= 4.5,
                    "classic badge WCAG AA contrast too low for ({id:?}, {tone:?}): {ratio:.2}"
                );
                assert_ne!(
                    bg, tokens.bg_window,
                    "classic badge bg collided with bg_window for ({id:?}, {tone:?})"
                );
                assert_ne!(
                    bg, tokens.bg_selected,
                    "classic badge bg blended into bg_selected for ({id:?}, {tone:?})"
                );
            }
        }

        // Verify custom surface/accent combinations also satisfy WCAG AA contrast.
        for (base_id, surface, accent) in [
            (ThemeId::MinimalLight, "#F3F1EC", "#475569"),
            (ThemeId::ZedOneDark, "#1C1E24", "#FACC15"),
        ] {
            let (custom, is_dark) =
                base_id
                    .tokens()
                    .with_custom_colors(base_id.is_dark(), Some(surface), Some(accent));
            for &tone in BadgeTone::ALL {
                let (bg, fg) = custom.classic_badge_colors(is_dark, tone);
                let ratio = fg.contrast_ratio(bg);
                assert!(
                    ratio >= 4.5,
                    "custom theme classic badge contrast too low for ({surface}, {accent}, {tone:?}): {ratio:.2}"
                );
            }
        }
    }

    #[test]
    fn text_ramp_steps_down_on_dark_backdrops_and_picks_up_their_hue() {
        let midnight_blue = RgbColor::from_hex(0x101828);
        let card = RgbColor::from_hex(0x1B253B);
        let ramp = TextRamp::derive(midnight_blue, card, true);

        let lum = |c: RgbColor| c.relative_luminance();
        assert!(lum(ramp.primary) > lum(ramp.secondary));
        assert!(lum(ramp.secondary) > lum(ramp.tertiary));
        assert!(lum(ramp.tertiary) > lum(ramp.placeholder));
        assert!(ramp.primary.contrast_ratio(card) >= 7.0);
        assert!(ramp.secondary.contrast_ratio(card) >= 5.5);
        assert!(ramp.tertiary.contrast_ratio(card) >= 4.5);
        assert!(ramp.placeholder.contrast_ratio(card) >= 3.0);
        assert!(ramp.secondary.b > ramp.secondary.r);
    }
}
