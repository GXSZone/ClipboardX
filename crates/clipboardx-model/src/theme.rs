use serde::{Deserialize, Serialize};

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
        Self::ZedOneDark,
        Self::CatppuccinMocha,
        Self::MinimalLight,
        Self::CatppuccinLatte,
    ];

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ZedOneDark => "One Dark",
            Self::CatppuccinMocha => "Catppuccin Mocha",
            Self::MinimalLight => "Minimal Light",
            Self::CatppuccinLatte => "Catppuccin Latte",
        }
    }

    pub const fn is_dark(self) -> bool {
        matches!(self, Self::ZedOneDark | Self::CatppuccinMocha)
    }

    /// Single authoritative lookup for theme color tokens.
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    AlwaysDark,
    AlwaysLight,
}

/// 24-bit sRGB color constant with zero heap allocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbHex(pub u32);

impl RgbHex {
    /// Parses `#RRGGBB`, `RRGGBB`, or shorthand `#RGB` / `RGB` strings into a 24-bit `RgbHex`.
    pub fn parse_hex(raw: &str) -> Option<Self> {
        let cleaned = raw.trim().trim_start_matches('#');
        match cleaned.len() {
            6 => u32::from_str_radix(cleaned, 16).ok().map(Self),
            3 => {
                let mut expanded = String::with_capacity(6);
                for ch in cleaned.chars() {
                    if !ch.is_ascii_hexdigit() {
                        return None;
                    }
                    expanded.push(ch);
                    expanded.push(ch);
                }
                u32::from_str_radix(&expanded, 16).ok().map(Self)
            }
            _ => None,
        }
    }

    /// Formats the color as an uppercase `#RRGGBB` string.
    pub fn to_hex_string(self) -> String {
        format!("#{:06X}", self.0 & 0x00FF_FFFF)
    }

    pub const fn r_u8(self) -> u8 {
        ((self.0 >> 16) & 0xFF) as u8
    }

    pub const fn g_u8(self) -> u8 {
        ((self.0 >> 8) & 0xFF) as u8
    }

    pub const fn b_u8(self) -> u8 {
        (self.0 & 0xFF) as u8
    }

    pub const fn from_rgb(r: u8, g: u8, b: u8) -> Self {
        Self(((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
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
        0.2126 * lin(self.r_u8()) + 0.7152 * lin(self.g_u8()) + 0.0722 * lin(self.b_u8())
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
        Self::from_rgb(
            blend(self.r_u8(), other.r_u8()),
            blend(self.g_u8(), other.g_u8()),
            blend(self.b_u8(), other.b_u8()),
        )
    }

    pub const fn as_rgba_f32(self, alpha: f32) -> [f32; 4] {
        [
            self.r_u8() as f32 / 255.0,
            self.g_u8() as f32 / 255.0,
            self.b_u8() as f32 / 255.0,
            alpha,
        ]
    }
}

/// Borderless tonal-layering color tokens for each desktop theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    pub bg_window: RgbHex,
    pub bg_surface: RgbHex,
    pub bg_elevated: RgbHex,
    pub bg_hover: RgbHex,
    pub bg_selected: RgbHex,
    pub bg_input: RgbHex,
    pub bg_code: RgbHex,
    pub text_primary: RgbHex,
    pub text_secondary: RgbHex,
    pub text_muted: RgbHex,
    pub accent_blue: RgbHex,
    pub accent_blue_soft: RgbHex,
    pub accent_green: RgbHex,
    pub accent_green_soft: RgbHex,
    pub accent_amber: RgbHex,
    pub accent_amber_soft: RgbHex,
    pub accent_purple: RgbHex,
    pub accent_purple_soft: RgbHex,
    pub accent_red: RgbHex,
    pub accent_on_primary: RgbHex,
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
        let surface_opt = custom_surface_hex.and_then(RgbHex::parse_hex);
        let accent_opt = custom_accent_hex.and_then(RgbHex::parse_hex);
        let is_dark = surface_opt.map_or(base_is_dark, RgbHex::is_dark);

        if let Some(surface) = surface_opt {
            if is_dark {
                self.bg_window = surface;
                self.bg_surface = surface.mix(RgbHex(0xFFFFFF), 0.055);
                self.bg_input = surface.mix(RgbHex(0xFFFFFF), 0.04);
                self.bg_elevated = surface.mix(RgbHex(0xFFFFFF), 0.105);
                self.bg_hover = surface.mix(RgbHex(0xFFFFFF), 0.155);
                self.bg_code = surface.mix(RgbHex(0x000000), 0.24);
                self.text_primary = RgbHex(0xF1F5F9);
                self.text_secondary = RgbHex(0x94A3B8);
                self.text_muted = RgbHex(0x64748B);
                self.accent_green = RgbHex(0x22C55E);
                self.accent_green_soft = surface.mix(self.accent_green, 0.20);
                self.accent_amber = RgbHex(0xF59E0B);
                self.accent_amber_soft = surface.mix(self.accent_amber, 0.20);
                self.accent_purple = RgbHex(0xA78BFA);
                self.accent_purple_soft = surface.mix(self.accent_purple, 0.22);
                self.accent_red = RgbHex(0xEF4444);
                self.shadow_primary_alpha = 102;
                self.shadow_tight_alpha = 41;
            } else {
                // Keep subtle 4-level tonal contrast even when the user picks pure `#FFFFFF`.
                let (win, card) = if surface.relative_luminance() > 0.94 {
                    (surface.mix(RgbHex(0x0F172A), 0.02), RgbHex(0xFFFFFF))
                } else {
                    (surface, surface.mix(RgbHex(0xFFFFFF), 0.56))
                };
                self.bg_window = win;
                self.bg_surface = card;
                self.bg_input = win.mix(RgbHex(0x0F172A), 0.045);
                self.bg_elevated = win.mix(RgbHex(0x0F172A), 0.07);
                self.bg_hover = win.mix(RgbHex(0x0F172A), 0.10);
                self.bg_code = win.mix(RgbHex(0x0F172A), 0.055);
                self.text_primary = RgbHex(0x111827);
                self.text_secondary = RgbHex(0x475569);
                self.text_muted = RgbHex(0x64748B);
                self.accent_green = RgbHex(0x34C759);
                self.accent_green_soft = win.mix(self.accent_green, 0.15);
                self.accent_amber = RgbHex(0xFF9500);
                self.accent_amber_soft = win.mix(self.accent_amber, 0.16);
                self.accent_purple = RgbHex(0xAF52DE);
                self.accent_purple_soft = win.mix(self.accent_purple, 0.14);
                self.accent_red = RgbHex(0xFF3B30);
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
                self.bg_window.mix(accent, 0.14)
            };
            self.bg_selected = if is_dark {
                self.bg_surface.mix(accent, 0.20)
            } else {
                self.bg_surface.mix(accent, 0.12)
            };
            let white = RgbHex(0xFFFFFF);
            let dark_ink = RgbHex(0x0F172A);
            self.accent_on_primary =
                if accent.contrast_ratio(white) >= accent.contrast_ratio(dark_ink) {
                    white
                } else {
                    dark_ink
                };
        }

        (self, is_dark)
    }
}

/// Color tokens for the default dark theme (`One Dark`).
pub const ONE_DARK_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbHex(0x14171D),
    bg_surface: RgbHex(0x1B1F27),
    bg_elevated: RgbHex(0x232833),
    bg_hover: RgbHex(0x2B313E),
    bg_selected: RgbHex(0x223452),
    bg_input: RgbHex(0x1A1E26),
    bg_code: RgbHex(0x111419),
    text_primary: RgbHex(0xF1F5F9),
    text_secondary: RgbHex(0x94A3B8),
    text_muted: RgbHex(0x64748B),
    accent_blue: RgbHex(0x3B82F6),
    accent_blue_soft: RgbHex(0x1B2F4D),
    accent_green: RgbHex(0x22C55E),
    accent_green_soft: RgbHex(0x122D21),
    accent_amber: RgbHex(0xF59E0B),
    accent_amber_soft: RgbHex(0x312512),
    accent_purple: RgbHex(0xA78BFA),
    accent_purple_soft: RgbHex(0x261E42),
    accent_red: RgbHex(0xEF4444),
    accent_on_primary: RgbHex(0xFFFFFF),
    shadow_primary_alpha: 102, // 0.40 * 255
    shadow_tight_alpha: 41,    // 0.16 * 255
};

/// Color tokens for the default light theme (`Minimal Light`, Apple Liquid Glass v2).
pub const MINIMAL_LIGHT_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbHex(0xF5F8FC),
    bg_surface: RgbHex(0xFFFFFF),
    bg_elevated: RgbHex(0xEEF3FA),
    bg_hover: RgbHex(0xF2F6FC),
    bg_selected: RgbHex(0xE8F2FF),
    bg_input: RgbHex(0xF3F6FB),
    bg_code: RgbHex(0xF7F9FC),
    text_primary: RgbHex(0x111827),
    text_secondary: RgbHex(0x4B5563),
    text_muted: RgbHex(0x6B7280),
    accent_blue: RgbHex(0x007AFF),
    accent_blue_soft: RgbHex(0xDCEEFF),
    accent_green: RgbHex(0x34C759),
    accent_green_soft: RgbHex(0xDCFCE7),
    accent_amber: RgbHex(0xFF9500),
    accent_amber_soft: RgbHex(0xFFF3DB),
    accent_purple: RgbHex(0xAF52DE),
    accent_purple_soft: RgbHex(0xF3E8FF),
    accent_red: RgbHex(0xFF3B30),
    accent_on_primary: RgbHex(0xFFFFFF),
    shadow_primary_alpha: 56, // ~0.22 * 255
    shadow_tight_alpha: 24,   // ~0.095 * 255
};

/// Soft dark theme: `Catppuccin Mocha`.
pub const CATPPUCCIN_MOCHA_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbHex(0x1E1E2E),
    bg_surface: RgbHex(0x24273A),
    bg_elevated: RgbHex(0x313244),
    bg_hover: RgbHex(0x3B3E54),
    bg_selected: RgbHex(0x363A59),
    bg_input: RgbHex(0x232638),
    bg_code: RgbHex(0x181825),
    text_primary: RgbHex(0xCDD6F4),
    text_secondary: RgbHex(0xA6ADC8),
    text_muted: RgbHex(0x6C7086),
    accent_blue: RgbHex(0x89B4FA),
    accent_blue_soft: RgbHex(0x2A324B),
    accent_green: RgbHex(0xA6E3A1),
    accent_green_soft: RgbHex(0x23382C),
    accent_amber: RgbHex(0xF9E2AF),
    accent_amber_soft: RgbHex(0x3A3222),
    accent_purple: RgbHex(0xCBA6F7),
    accent_purple_soft: RgbHex(0x352B49),
    accent_red: RgbHex(0xF38BA8),
    accent_on_primary: RgbHex(0x11111B),
    shadow_primary_alpha: 102,
    shadow_tight_alpha: 41,
};

/// Warm light theme: `Catppuccin Latte`.
pub const CATPPUCCIN_LATTE_TOKENS: ThemeTokens = ThemeTokens {
    bg_window: RgbHex(0xFCFCFE),
    bg_surface: RgbHex(0xFFFFFF),
    bg_elevated: RgbHex(0xEEF0F6),
    bg_hover: RgbHex(0xF1F3F9),
    bg_selected: RgbHex(0xEAE6FD),
    bg_input: RgbHex(0xF3F4F8),
    bg_code: RgbHex(0xF6F7FB),
    text_primary: RgbHex(0x4C4F69),
    text_secondary: RgbHex(0x5C5F77),
    text_muted: RgbHex(0x7E8296),
    accent_blue: RgbHex(0x1E66F5),
    accent_blue_soft: RgbHex(0xDCE6FD),
    accent_green: RgbHex(0x40A02B),
    accent_green_soft: RgbHex(0xDDF4D9),
    accent_amber: RgbHex(0xDF8E1D),
    accent_amber_soft: RgbHex(0xFCECD4),
    accent_purple: RgbHex(0x8839EF),
    accent_purple_soft: RgbHex(0xEDE0FD),
    accent_red: RgbHex(0xD20F39),
    accent_on_primary: RgbHex(0xFFFFFF),
    shadow_primary_alpha: 71,
    shadow_tight_alpha: 34,
};

/// Shared pixel dimensions and timing constants for the desktop UI (Apple Liquid Glass v2).
pub struct LayoutSpec;

impl LayoutSpec {
    pub const WINDOW_DUAL_WIDTH: f32 = 716.0;
    pub const WINDOW_SLIM_WIDTH: f32 = 342.0;
    pub const WINDOW_HEIGHT: f32 = 460.0;
    pub const WINDOW_RADIUS: f32 = 24.0;

    pub const TOPBAR_DUAL_HEIGHT: f32 = 34.0;
    pub const TOPBAR_SLIM_HEIGHT: f32 = 34.0;
    pub const SEARCH_DUAL_HEIGHT: f32 = 34.0;
    pub const SEARCH_SLIM_HEIGHT: f32 = 34.0;
    pub const FILTER_STRIP_HEIGHT: f32 = 30.0;
    pub const FILTER_TRACK_DUAL_HEIGHT: f32 = 28.0;
    pub const FILTER_TRACK_SLIM_HEIGHT: f32 = 28.0;
    pub const FOOTER_HEIGHT: f32 = 22.0;

    pub const LEFT_LIST_WIDTH: f32 = 264.0;
    pub const RIGHT_PREVIEW_WIDTH: f32 = 420.0;
    pub const RIGHT_SURFACE_RADIUS: f32 = 17.0;
    pub const ISLAND_RADIUS: f32 = 17.0;
    pub const CARD_RADIUS: f32 = 14.0;
    pub const SUBCARD_RADIUS: f32 = 13.0;
    pub const POPOVER_RADIUS: f32 = 18.0;
    pub const STICKER_RADIUS: f32 = 20.0;
    pub const SMART_CARD_RADIUS: f32 = 22.0;

    pub const LIST_ROW_HEIGHT: f32 = 47.0;
    pub const LIST_ROW_SLIM_HEIGHT: f32 = 47.0;
    pub const LIST_ROW_GAP: f32 = 3.0;
    pub const LIST_ROW_STRIDE: f32 = Self::LIST_ROW_HEIGHT + Self::LIST_ROW_GAP;
    pub const LIST_ROW_SLIM_STRIDE: f32 = Self::LIST_ROW_SLIM_HEIGHT + Self::LIST_ROW_GAP;
    pub const IMAGE_ROW_HEIGHT: f32 = 82.0;
    pub const IMAGE_THUMB_HEIGHT: f32 = 70.0;
    pub const LIST_ROW_RADIUS: f32 = 12.0;
    pub const TYPE_BADGE_SIZE: f32 = 28.0;
    pub const TYPE_BADGE_SLIM_SIZE: f32 = 28.0;
    pub const TYPE_BADGE_RADIUS: f32 = 8.0;

    pub const SETTINGS_NAV_WIDTH: f32 = 178.0;
    pub const SETTINGS_CARD_RADIUS: f32 = 14.0;

    pub const COLLAPSE_DURATION_MS: u64 = 180;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel_luminance(c: RgbHex) -> f64 {
        let lin = |u: u8| {
            let v = f64::from(u) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(c.r_u8()) + 0.7152 * lin(c.g_u8()) + 0.0722 * lin(c.b_u8())
    }

    #[test]
    fn all_themes_have_distinct_surface_hierarchy() {
        for id in ThemeId::ALL {
            let t = id.tokens();
            assert_ne!(t.bg_window, t.bg_surface);
            assert_ne!(t.bg_window, t.bg_input);
            assert_ne!(t.bg_surface, t.bg_elevated);
            assert_ne!(t.bg_surface, t.bg_code);
            assert_ne!(t.bg_code, t.bg_elevated);
            assert_ne!(t.text_primary, t.bg_surface);
            let l1 = rel_luminance(t.accent_blue);
            let l2 = rel_luminance(t.accent_on_primary);
            let ratio = (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05);
            assert!(
                ratio >= 3.6,
                "primary CTA contrast too low for {id:?}: {ratio:.2}"
            );
        }
    }

    #[test]
    fn custom_surface_and_accent_derive_accessible_tonal_hierarchy() {
        assert_eq!(RgbHex::parse_hex("#f3f1ec"), Some(RgbHex(0xF3F1EC)));
        assert_eq!(RgbHex::parse_hex("abc"), Some(RgbHex(0xAABBCC)));
        assert!(RgbHex::parse_hex("not-hex").is_none());

        // Warm eye-care light surface + muted slate accent.
        let (light_tokens, light_dark) =
            MINIMAL_LIGHT_TOKENS.with_custom_colors(false, Some("#F3F1EC"), Some("#475569"));
        assert!(!light_dark);
        assert_eq!(light_tokens.bg_window, RgbHex(0xF3F1EC));
        assert_ne!(light_tokens.bg_window, light_tokens.bg_surface);
        assert_ne!(light_tokens.bg_surface, light_tokens.bg_code);
        assert_eq!(light_tokens.accent_blue, RgbHex(0x475569));
        assert_eq!(light_tokens.accent_on_primary, RgbHex(0xFFFFFF));

        // Dark charcoal surface + bright amber accent automatically picks dark ink on primary CTA.
        let (dark_tokens, is_dark) =
            ONE_DARK_TOKENS.with_custom_colors(true, Some("#1C1E24"), Some("#FACC15"));
        assert!(is_dark);
        assert_eq!(dark_tokens.bg_window, RgbHex(0x1C1E24));
        assert_ne!(dark_tokens.bg_window, dark_tokens.bg_surface);
        assert_ne!(dark_tokens.bg_window, dark_tokens.bg_code);
        assert_eq!(dark_tokens.accent_on_primary, RgbHex(0x0F172A));
    }

    #[test]
    fn minimal_light_and_layout_spec_match_apple_liquid_glass_v2() {
        let light = ThemeId::MinimalLight.tokens();
        assert_eq!(light.accent_blue, RgbHex(0x007AFF));
        assert_eq!(light.accent_green, RgbHex(0x34C759));
        assert_eq!(light.accent_red, RgbHex(0xFF3B30));
        assert_eq!(light.accent_purple, RgbHex(0xAF52DE));
        assert_eq!(light.accent_amber, RgbHex(0xFF9500));
        assert_eq!(light.text_primary, RgbHex(0x111827));

        assert_eq!(LayoutSpec::WINDOW_DUAL_WIDTH, 716.0);
        assert_eq!(LayoutSpec::WINDOW_SLIM_WIDTH, 342.0);
        assert_eq!(LayoutSpec::WINDOW_HEIGHT, 460.0);
        assert_eq!(LayoutSpec::WINDOW_RADIUS, 24.0);
        assert_eq!(LayoutSpec::LEFT_LIST_WIDTH, 264.0);
        assert_eq!(LayoutSpec::SETTINGS_NAV_WIDTH, 178.0);
        assert_eq!(LayoutSpec::LIST_ROW_HEIGHT, 47.0);
        assert_eq!(LayoutSpec::LIST_ROW_STRIDE, 50.0);
        assert_eq!(LayoutSpec::LIST_ROW_SLIM_HEIGHT, 47.0);
        assert_eq!(LayoutSpec::LIST_ROW_SLIM_STRIDE, 50.0);
    }
}
