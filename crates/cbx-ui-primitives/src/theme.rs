//! Semantic theme palette projection, Fira Code font registration, ambient drop shadows,
//! and easing curves derived strictly from `cbx_domain::ThemeTokens`.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use cbx_domain::{AppConfig, BadgeTone, RgbColor, TextRamp, ThemeId, ThemeMode, ThemeTokens};
use gpui_kit::component::{
    Theme as ComponentTheme, ThemeConfig as ComponentThemeConfig, ThemeMode as ComponentThemeMode,
};
use gpui_kit::{App, BoxShadow, FontWeight, Hsla, Rgba, Window, WindowAppearance, point, px};

/// Embedded Fira Code static font weights for monospace rendering.
const FIRA_CODE_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/FiraCode-Regular.ttf");
const FIRA_CODE_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/FiraCode-Medium.ttf");
const FIRA_CODE_BOLD: &[u8] = include_bytes!("../../../assets/fonts/FiraCode-Bold.ttf");

/// Embedded Inter static font weights for crisp badge, keycap, and Latin/numeric typography
/// across hosts where Inter is not preinstalled.
const INTER_REGULAR: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Inter-Medium.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf");
const INTER_BOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-Bold.ttf");

/// Default fallback UI font family before runtime font enumeration completes.
const DEFAULT_UI_FONT_FAMILY: &str = "Noto Sans SC";

/// Ordered cross-platform UI font family preference list covering variable/static Noto Sans SC,
/// Linux `noto-fonts-cjk` (`Noto Sans CJK SC`), Source Han Sans, macOS PingFang, Windows YaHei,
/// WenQuanYi, and the embedded `Inter` fallback.
pub const UI_FONT_FAMILY_CANDIDATES: &[&str] = &[
    "Noto Sans SC",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "Source Han Sans CN",
    "PingFang SC",
    "HarmonyOS Sans SC",
    "MiSans",
    "Sarasa UI SC",
    "Sarasa Gothic SC",
    "Microsoft YaHei UI",
    "Microsoft YaHei",
    "微软雅黑 UI",
    "微软雅黑",
    "等线",
    "WenQuanYi Micro Hei",
    "WenQuanYi Zen Hei",
    "Droid Sans Fallback",
    "Inter",
];

static RESOLVED_UI_FONT_FAMILY: OnceLock<&'static str> = OnceLock::new();

/// Selects the highest-priority UI font family present in `installed_families` (ASCII
/// case-insensitive), falling back to `Noto Sans SC` when no candidate is reported.
pub fn select_ui_font_family<S: AsRef<str>>(installed_families: &[S]) -> &'static str {
    for &candidate in UI_FONT_FAMILY_CANDIDATES {
        if installed_families
            .iter()
            .any(|name| name.as_ref().trim().to_lowercase() == candidate.to_lowercase())
        {
            return candidate;
        }
    }
    DEFAULT_UI_FONT_FAMILY
}

/// Registers embedded font faces into the GPUI text system and caches the best matching installed
/// UI font family to avoid repeated missing-family fallback warnings (e.g. `Noto Sans SC` vs
/// Linux `Noto Sans CJK SC`).
pub fn register_embedded_fonts(cx: &App) {
    let fonts = vec![
        Cow::Borrowed(FIRA_CODE_REGULAR),
        Cow::Borrowed(FIRA_CODE_MEDIUM),
        Cow::Borrowed(FIRA_CODE_BOLD),
        Cow::Borrowed(INTER_REGULAR),
        Cow::Borrowed(INTER_MEDIUM),
        Cow::Borrowed(INTER_SEMIBOLD),
        Cow::Borrowed(INTER_BOLD),
    ];
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!(error = %err, "failed to register embedded font faces");
    }
    let installed = cx.text_system().all_font_names();
    let chosen = select_ui_font_family(&installed);
    let _ = RESOLVED_UI_FONT_FAMILY.set(chosen);
    tracing::debug!(ui_font_family = chosen, "resolved primary UI font family");
}

/// Lazily registers embedded font faces once before the first production window opens so headless
/// tray / `--minimized` startup avoids initializing the OS font rasterizer prematurely.
pub fn ensure_embedded_fonts_registered(cx: &App) {
    static REGISTERED: AtomicBool = AtomicBool::new(false);
    if !REGISTERED.swap(true, Ordering::AcqRel) {
        register_embedded_fonts(cx);
    }
}

/// Primary UI font family resolved from installed system/embedded fonts (defaults to
/// `Noto Sans SC`, automatically matching `Noto Sans CJK SC` on Arch/CachyOS/Ubuntu Linux).
pub fn ui_font_family() -> &'static str {
    RESOLVED_UI_FONT_FAMILY
        .get()
        .copied()
        .unwrap_or(DEFAULT_UI_FONT_FAMILY)
}

/// Latin / numeric badge and keycap font family (`Inter`).
pub const fn inter_font_family() -> &'static str {
    "Inter"
}

/// Monospace font family (`Fira Code`, embedded cross-platform).
pub const fn mono_font_family() -> &'static str {
    "Fira Code"
}

/// Calibrated bold weight for `Noto Sans SC` UI headings and labels.
/// On platforms whose font rasterizer inflates synthetic bold at weight 700 (such as
/// Windows DirectWrite `NotoSansSC-VF.ttf`), `SEMIBOLD` (600) produces balanced stroke thickness.
pub const fn ui_weight_bold_for(prefer_semibold: bool) -> FontWeight {
    if prefer_semibold {
        FontWeight::SEMIBOLD
    } else {
        FontWeight::BOLD
    }
}

/// Resolved GPUI color palette derived strictly from `cbx_domain::ThemeTokens`.
#[derive(Clone, Debug)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub bg_window: Hsla,
    pub bg_surface: Hsla,
    /// Detail column island (`L1`, `bg_surface` by default).
    pub bg_detail_pane: Hsla,
    /// Content well inside the detail pane: text, code, file list, and image canvas (`L2`,
    /// `bg_subcard` by default).
    pub bg_detail_well: Hsla,
    pub bg_subcard: Hsla,
    pub bg_recessed: Hsla,
    pub bg_control_secondary: Hsla,
    pub bg_hover: Hsla,
    pub bg_selected: Hsla,
    pub bg_selected_keycap: Hsla,
    pub bg_keycap: Hsla,
    pub divider_subtle: Hsla,
    pub toggle_off: Hsla,
    pub scrollbar_track: Hsla,
    pub scrollbar_thumb: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_tertiary: Hsla,
    pub text_muted: Hsla,
    pub text_placeholder: Hsla,
    pub accent_blue: Hsla,
    pub accent_blue_soft: Hsla,
    pub accent_blue_ink: Hsla,
    pub accent_green: Hsla,
    pub accent_green_soft: Hsla,
    pub accent_green_ink: Hsla,
    pub accent_amber: Hsla,
    pub accent_amber_soft: Hsla,
    pub accent_amber_ink: Hsla,
    pub accent_purple: Hsla,
    pub accent_purple_soft: Hsla,
    pub accent_purple_ink: Hsla,
    pub accent_red: Hsla,
    pub accent_red_soft: Hsla,
    pub accent_red_ink: Hsla,
    pub accent_on_primary: Hsla,
    pub shadow_primary_alpha: f32,
    pub shadow_tight_alpha: f32,
    classic_badge_tiles: [(Hsla, Hsla); 7],
}

/// Precomputed translucent surface shades for glassmorphic panel modes (`window_opacity < 100`).
#[derive(Clone, Debug)]
pub struct GlassTokensCache {
    pub opacity_factor: f32,
    pub bg_window_glass: Hsla,
    pub bg_surface_glass: Hsla,
    pub bg_elevated_glass: Hsla,
}

impl GlassTokensCache {
    pub fn from_palette(palette: &ThemePalette, opacity_percent: u8) -> Self {
        let clamped = opacity_percent.clamp(30, 100);
        let alpha = f32::from(clamped) / 100.0;
        let with_alpha = |mut color: Hsla, mult: f32| {
            // Honor the configured opacity exactly. A 0.45 floor made every setting between 30%
            // and 44% render identically at 45%, silently discarding the user's choice.
            color.a = (color.a * alpha * mult).clamp(0.0, 1.0);
            color
        };
        Self {
            opacity_factor: alpha,
            bg_window_glass: with_alpha(palette.bg_window, 1.0),
            bg_surface_glass: with_alpha(palette.bg_surface, 1.02),
            bg_elevated_glass: with_alpha(palette.bg_control_secondary, 1.04),
        }
    }
}

/// Signature identifying the effective theme (base preset + optional custom surface/accent overrides).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeSignature {
    pub theme_id: ThemeId,
    pub custom_surface_hex: Option<String>,
    pub custom_accent_hex: Option<String>,
    pub is_dark: bool,
}

impl ThemeSignature {
    pub fn from_config(config: &AppConfig, appearance: WindowAppearance) -> Self {
        let theme_id = resolve_theme_id(config, appearance);
        let is_dark = theme_id
            .tokens()
            .with_custom_colors(
                theme_id.is_dark(),
                config.portable.custom_surface_hex.as_deref(),
                config.portable.custom_accent_hex.as_deref(),
            )
            .1;
        Self {
            theme_id,
            custom_surface_hex: config.portable.custom_surface_hex.clone(),
            custom_accent_hex: config.portable.custom_accent_hex.clone(),
            is_dark,
        }
    }
}

/// Estimated mid-tone desktop tint behind a translucent glass panel used to guarantee WCAG text
/// legibility when foreground surface alpha drops.
const GLASS_BACKDROP_DARK: RgbColor = RgbColor::from_hex(0x1E1F24);
const GLASS_BACKDROP_LIGHT: RgbColor = RgbColor::from_hex(0xF4F5F7);

/// Surface-alpha breakdown used by [`ThemePalette::glass_layered`] and [`ThemePalette::glass_uniform`].
#[derive(Clone, Copy)]
struct GlassAlphas {
    layer: f32,
    island: f32,
    pane: f32,
    well: f32,
    control: f32,
    accent: f32,
}

impl ThemePalette {
    /// Builds a GPUI palette from the SSOT theme identifier.
    pub fn from_theme_id(theme_id: ThemeId) -> Self {
        Self::from_tokens(theme_id.tokens(), theme_id.is_dark())
    }

    /// Resolves the effective GPUI palette from `AppConfig` and OS appearance, applying
    /// any custom panel surface and/or accent `#HEX` overrides cleanly.
    pub fn resolve_for_config(config: &AppConfig, appearance: WindowAppearance) -> Self {
        let theme_id = resolve_theme_id(config, appearance);
        let (tokens, is_dark) = theme_id.tokens().with_custom_colors(
            theme_id.is_dark(),
            config.portable.custom_surface_hex.as_deref(),
            config.portable.custom_accent_hex.as_deref(),
        );
        Self::from_tokens(tokens, is_dark)
    }

    /// Converts concrete SSOT `ThemeTokens` plus dark/light polarity into GPUI HSLA values.
    pub fn from_tokens(tokens: ThemeTokens, is_dark: bool) -> Self {
        let mut classic_badge_tiles = [(Hsla::default(), Hsla::default()); 7];
        for &tone in BadgeTone::ALL {
            let (bg, fg) = tokens.classic_badge_colors(is_dark, tone);
            classic_badge_tiles[tone.index()] = (hex_to_hsla(bg, 1.0), hex_to_hsla(fg, 1.0));
        }
        Self {
            is_dark,
            bg_window: hex_to_hsla(tokens.bg_window, 1.0),
            bg_surface: hex_to_hsla(tokens.bg_surface, 1.0),
            bg_detail_pane: hex_to_hsla(tokens.bg_surface, 1.0),
            bg_detail_well: hex_to_hsla(tokens.bg_subcard, 1.0),
            bg_subcard: hex_to_hsla(tokens.bg_subcard, 1.0),
            bg_recessed: hex_to_hsla(tokens.bg_recessed, 1.0),
            bg_control_secondary: hex_to_hsla(tokens.bg_control_secondary, 1.0),
            bg_hover: hex_to_hsla(tokens.bg_hover, 1.0),
            bg_selected: hex_to_hsla(tokens.bg_selected, 1.0),
            bg_selected_keycap: hex_to_hsla(tokens.bg_selected_keycap, 1.0),
            bg_keycap: hex_to_hsla(tokens.bg_keycap, 1.0),
            divider_subtle: hex_to_hsla(tokens.divider_subtle, 1.0),
            toggle_off: hex_to_hsla(tokens.toggle_off, 1.0),
            scrollbar_track: hex_to_hsla(tokens.scrollbar_track, 1.0),
            scrollbar_thumb: hex_to_hsla(tokens.scrollbar_thumb, 1.0),
            text_primary: hex_to_hsla(tokens.text_primary, 1.0),
            text_secondary: hex_to_hsla(tokens.text_secondary, 1.0),
            text_tertiary: hex_to_hsla(tokens.text_tertiary, 1.0),
            text_muted: hex_to_hsla(tokens.text_muted, 1.0),
            text_placeholder: hex_to_hsla(tokens.text_placeholder, 1.0),
            accent_blue: hex_to_hsla(tokens.accent_blue, 1.0),
            accent_blue_soft: hex_to_hsla(tokens.accent_blue_soft, 1.0),
            accent_blue_ink: hex_to_hsla(tokens.accent_blue_ink, 1.0),
            accent_green: hex_to_hsla(tokens.accent_green, 1.0),
            accent_green_soft: hex_to_hsla(tokens.accent_green_soft, 1.0),
            accent_green_ink: hex_to_hsla(tokens.accent_green_ink, 1.0),
            accent_amber: hex_to_hsla(tokens.accent_amber, 1.0),
            accent_amber_soft: hex_to_hsla(tokens.accent_amber_soft, 1.0),
            accent_amber_ink: hex_to_hsla(tokens.accent_amber_ink, 1.0),
            accent_purple: hex_to_hsla(tokens.accent_purple, 1.0),
            accent_purple_soft: hex_to_hsla(tokens.accent_purple_soft, 1.0),
            accent_purple_ink: hex_to_hsla(tokens.accent_purple_ink, 1.0),
            accent_red: hex_to_hsla(tokens.accent_red, 1.0),
            accent_red_soft: hex_to_hsla(tokens.accent_red_soft, 1.0),
            accent_red_ink: hex_to_hsla(tokens.accent_red_ink, 1.0),
            accent_on_primary: hex_to_hsla(tokens.accent_on_primary, 1.0),
            shadow_primary_alpha: f32::from(tokens.shadow_primary_alpha) / 255.0,
            shadow_tight_alpha: f32::from(tokens.shadow_tight_alpha) / 255.0,
            classic_badge_tiles,
        }
    }

    /// Resolves precomputed vibrant `(background, foreground)` colors for classic `26x26`
    /// semantic type badge tiles without blending into `bg_window` or `bg_selected`.
    pub fn classic_badge_tile_colors(&self, tone: BadgeTone) -> (Hsla, Hsla) {
        self.classic_badge_tiles[tone.index()]
    }

    /// Resolves `(background, foreground)` colors for a semantic [`BadgeTone`].
    pub fn badge_tone_colors(&self, tone: BadgeTone) -> (Hsla, Hsla) {
        match tone {
            BadgeTone::Purple => (self.accent_purple_soft, self.accent_purple_ink),
            BadgeTone::Green => (self.accent_green_soft, self.accent_green_ink),
            BadgeTone::Amber => (self.accent_amber_soft, self.accent_amber_ink),
            BadgeTone::Blue => (self.accent_blue_soft, self.accent_blue_ink),
            BadgeTone::Slate => (self.bg_keycap, self.text_secondary),
            BadgeTone::Ink => {
                if self.is_dark {
                    (
                        hex_to_hsla(RgbColor::from_hex(0x0F172A), 1.0),
                        hex_to_hsla(RgbColor::from_hex(0xF8FAFC), 1.0),
                    )
                } else {
                    (
                        hex_to_hsla(RgbColor::from_hex(0x0F172A), 1.0),
                        hex_to_hsla(RgbColor::from_hex(0xFFFFFF), 1.0),
                    )
                }
            }
            BadgeTone::Red => (self.accent_red_soft, self.accent_red_ink),
        }
    }

    /// Progressive ambient drop shadow sized strictly inside the compact `14px` outer
    /// transparent shadow margin so every Gaussian tail decays smoothly to `0.0` alpha
    /// without blocking clicks on underlying desktop applications.
    pub fn window_shadows(&self) -> Vec<BoxShadow> {
        if self.is_dark {
            vec![
                BoxShadow {
                    color: rgba_black(self.shadow_primary_alpha * 0.52),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(9.5),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_black(self.shadow_tight_alpha * 0.80),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.5),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        } else {
            vec![
                BoxShadow {
                    color: hex_to_hsla(RgbColor::from_hex(0x0F1729), 0.10),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(9.5),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: hex_to_hsla(RgbColor::from_hex(0x0F1729), 0.045),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(2.5),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ]
        }
    }

    /// Compact soft ambient drop shadow for context menus and confirmation/editor modals (`r=14`).
    pub fn modal_menu_shadows(&self) -> Vec<BoxShadow> {
        let base_alpha = if self.is_dark { 0.30 } else { 0.095 };
        let tight_alpha = if self.is_dark { 0.15 } else { 0.04 };
        vec![
            BoxShadow {
                color: hex_to_hsla(RgbColor::from_hex(0x0F172A), base_alpha),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(9.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: hex_to_hsla(RgbColor::from_hex(0x0F172A), tight_alpha),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.5),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Compact soft ambient drop shadow for anchored popovers and hover preview cards (`r=12..14`).
    pub fn popover_shadows(&self) -> Vec<BoxShadow> {
        let base_alpha = if self.is_dark { 0.28 } else { 0.09 };
        let tight_alpha = if self.is_dark { 0.14 } else { 0.04 };
        vec![
            BoxShadow {
                color: hex_to_hsla(RgbColor::from_hex(0x0F1729), base_alpha),
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(9.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: hex_to_hsla(RgbColor::from_hex(0x0F1729), tight_alpha),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(2.5),
                spread_radius: px(0.0),
                inset: false,
            },
        ]
    }

    /// Subtle single-layer elevation shadow exclusively for active segmented pills (`blur=2, off=(0,1)`).
    pub fn segmented_pill_shadows(&self) -> Vec<BoxShadow> {
        let alpha = if self.is_dark { 0.22 } else { 0.06 };
        vec![BoxShadow {
            color: hex_to_hsla(RgbColor::from_hex(0x0F1729), alpha),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(2.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    }

    /// Smoothly interpolates every semantic color token between two themes for the
    /// 280ms dark/light hot theme cross-fade.
    pub fn lerp(from: &Self, to: &Self, t: f32) -> Self {
        let p = t.clamp(0.0, 1.0);
        if p <= 0.001 {
            return from.clone();
        }
        if p >= 0.999 {
            return to.clone();
        }
        Self {
            is_dark: if p < 0.5 { from.is_dark } else { to.is_dark },
            bg_window: lerp_hsla(from.bg_window, to.bg_window, p),
            bg_surface: lerp_hsla(from.bg_surface, to.bg_surface, p),
            bg_detail_pane: lerp_hsla(from.bg_detail_pane, to.bg_detail_pane, p),
            bg_detail_well: lerp_hsla(from.bg_detail_well, to.bg_detail_well, p),
            bg_subcard: lerp_hsla(from.bg_subcard, to.bg_subcard, p),
            bg_recessed: lerp_hsla(from.bg_recessed, to.bg_recessed, p),
            bg_control_secondary: lerp_hsla(from.bg_control_secondary, to.bg_control_secondary, p),
            bg_hover: lerp_hsla(from.bg_hover, to.bg_hover, p),
            bg_selected: lerp_hsla(from.bg_selected, to.bg_selected, p),
            bg_selected_keycap: lerp_hsla(from.bg_selected_keycap, to.bg_selected_keycap, p),
            bg_keycap: lerp_hsla(from.bg_keycap, to.bg_keycap, p),
            divider_subtle: lerp_hsla(from.divider_subtle, to.divider_subtle, p),
            toggle_off: lerp_hsla(from.toggle_off, to.toggle_off, p),
            scrollbar_track: lerp_hsla(from.scrollbar_track, to.scrollbar_track, p),
            scrollbar_thumb: lerp_hsla(from.scrollbar_thumb, to.scrollbar_thumb, p),
            text_primary: lerp_hsla(from.text_primary, to.text_primary, p),
            text_secondary: lerp_hsla(from.text_secondary, to.text_secondary, p),
            text_tertiary: lerp_hsla(from.text_tertiary, to.text_tertiary, p),
            text_muted: lerp_hsla(from.text_muted, to.text_muted, p),
            text_placeholder: lerp_hsla(from.text_placeholder, to.text_placeholder, p),
            accent_blue: lerp_hsla(from.accent_blue, to.accent_blue, p),
            accent_blue_soft: lerp_hsla(from.accent_blue_soft, to.accent_blue_soft, p),
            accent_blue_ink: lerp_hsla(from.accent_blue_ink, to.accent_blue_ink, p),
            accent_green: lerp_hsla(from.accent_green, to.accent_green, p),
            accent_green_soft: lerp_hsla(from.accent_green_soft, to.accent_green_soft, p),
            accent_green_ink: lerp_hsla(from.accent_green_ink, to.accent_green_ink, p),
            accent_amber: lerp_hsla(from.accent_amber, to.accent_amber, p),
            accent_amber_soft: lerp_hsla(from.accent_amber_soft, to.accent_amber_soft, p),
            accent_amber_ink: lerp_hsla(from.accent_amber_ink, to.accent_amber_ink, p),
            accent_purple: lerp_hsla(from.accent_purple, to.accent_purple, p),
            accent_purple_soft: lerp_hsla(from.accent_purple_soft, to.accent_purple_soft, p),
            accent_purple_ink: lerp_hsla(from.accent_purple_ink, to.accent_purple_ink, p),
            accent_red: lerp_hsla(from.accent_red, to.accent_red, p),
            accent_red_soft: lerp_hsla(from.accent_red_soft, to.accent_red_soft, p),
            accent_red_ink: lerp_hsla(from.accent_red_ink, to.accent_red_ink, p),
            accent_on_primary: lerp_hsla(from.accent_on_primary, to.accent_on_primary, p),
            shadow_primary_alpha: lerp_f32(from.shadow_primary_alpha, to.shadow_primary_alpha, p),
            shadow_tight_alpha: lerp_f32(from.shadow_tight_alpha, to.shadow_tight_alpha, p),
            classic_badge_tiles: std::array::from_fn(|i| {
                (
                    lerp_hsla(
                        from.classic_badge_tiles[i].0,
                        to.classic_badge_tiles[i].0,
                        p,
                    ),
                    lerp_hsla(
                        from.classic_badge_tiles[i].1,
                        to.classic_badge_tiles[i].1,
                        p,
                    ),
                )
            }),
        }
    }

    /// Returns a glass-tinted copy of this palette that preserves layered Bento hierarchy
    /// (islands, controls, and active selection step slightly higher in opacity than base layers),
    /// tailored for the Settings center over a native translucent glass backdrop.
    pub fn glass_layered(&self, alpha: f32) -> Self {
        let a = alpha.clamp(0.0, 1.0);
        let island = (a + 0.12).min(1.0);
        let control = (a + 0.20).min(1.0);
        let accent = (a + 0.25).min(1.0);
        self.glass_tinted(GlassAlphas {
            layer: a,
            island,
            pane: island,
            well: a,
            control,
            accent,
        })
    }

    /// Returns a glass-tinted copy of this palette with a uniform translucent film for list rows
    /// and chrome, a thinner detail-pane island (`0.4 * alpha`), and a fully clear detail content
    /// well (`0.0`) so text/code/media sit directly on the native glass pane without nested fog.
    pub fn glass_uniform(&self, alpha: f32) -> Self {
        let a = alpha.clamp(0.0, 1.0);
        self.glass_tinted(GlassAlphas {
            layer: a,
            island: a,
            pane: (a * 0.4).min(1.0),
            well: 0.0,
            control: a,
            accent: a,
        })
    }

    /// Re-derives the 5-tier text ink ramp against the estimated effective background produced by
    /// compositing the glass surface tint over a representative light/dark backdrop.
    fn glass_text_ramp(&self, layer_alpha: f32, island_alpha: f32) -> TextRamp {
        let backdrop_est = if self.is_dark {
            GLASS_BACKDROP_DARK
        } else {
            GLASS_BACKDROP_LIGHT
        };
        let eff_bg = backdrop_est.mix(hsla_to_rgb(self.bg_window), layer_alpha);
        let eff_card = backdrop_est.mix(hsla_to_rgb(self.bg_surface), island_alpha);
        TextRamp::derive(eff_bg, eff_card, self.is_dark)
    }

    fn glass_tinted(&self, alphas: GlassAlphas) -> Self {
        let tint = |mut color: Hsla, a: f32| {
            color.a *= a;
            color
        };
        let ramp = self.glass_text_ramp(alphas.layer, alphas.island);
        Self {
            bg_window: tint(self.bg_window, alphas.layer),
            bg_surface: tint(self.bg_surface, alphas.island),
            bg_detail_pane: tint(self.bg_detail_pane, alphas.pane),
            bg_detail_well: tint(self.bg_detail_well, alphas.well),
            bg_subcard: tint(self.bg_subcard, alphas.layer),
            bg_recessed: tint(self.bg_recessed, alphas.layer),
            bg_control_secondary: tint(self.bg_control_secondary, alphas.control),
            bg_hover: tint(self.bg_hover, alphas.control),
            bg_selected: tint(self.bg_selected, alphas.accent),
            bg_selected_keycap: tint(self.bg_selected_keycap, alphas.accent),
            bg_keycap: tint(self.bg_keycap, alphas.control),
            divider_subtle: tint(self.divider_subtle, alphas.control),
            toggle_off: tint(self.toggle_off, alphas.control),
            scrollbar_track: tint(self.scrollbar_track, alphas.layer),
            scrollbar_thumb: tint(self.scrollbar_thumb, alphas.control),
            text_primary: hex_to_hsla(ramp.primary, 1.0),
            text_secondary: hex_to_hsla(ramp.secondary, 1.0),
            text_tertiary: hex_to_hsla(ramp.tertiary, 1.0),
            text_muted: hex_to_hsla(ramp.muted, 1.0),
            text_placeholder: hex_to_hsla(ramp.placeholder, 1.0),
            accent_blue_soft: tint(self.accent_blue_soft, alphas.accent),
            accent_green_soft: tint(self.accent_green_soft, alphas.accent),
            accent_amber_soft: tint(self.accent_amber_soft, alphas.accent),
            accent_purple_soft: tint(self.accent_purple_soft, alphas.accent),
            accent_red_soft: tint(self.accent_red_soft, alphas.accent),
            ..self.clone()
        }
    }
}

/// Motion timing and offset constants (`cubic-bezier(0.22, 1.0, 0.36, 1.0)` shared across transitions).
pub struct MotionSpec;

impl MotionSpec {
    /// Dual-pane collapse (`700 -> 336`) shell width duration.
    pub const DRAWER_COLLAPSE_MS: f32 = 180.0;
    /// Slim expand (`336 -> 700`) shell width duration.
    pub const DRAWER_EXPAND_MS: f32 = 180.0;
    /// Capsule hover spring anticipation and hover open threshold.
    pub const CAPSULE_HOVER_SPRING_MS: f32 = 180.0;
    pub const CAPSULE_HOVER_OPEN_MS: u64 = 20;
    pub const CAPSULE_HOVER_ICON_SCALE: f32 = 1.14;
    /// Panel to mini-capsule collapse duration.
    pub const CAPSULE_COLLAPSE_MS: f32 = 180.0;
    /// Mini-capsule to main panel expansion duration.
    pub const FULL_EXPAND_MS: f32 = 180.0;
    /// Global dark/light theme cross-fade duration.
    pub const THEME_CROSSFADE_MS: f32 = 280.0;
    /// Settings view enter and exit transition durations and offsets.
    pub const SETTINGS_ENTER_MS: f32 = 220.0;
    pub const SETTINGS_ENTER_SLIDE_X: f32 = 16.0;
    pub const SETTINGS_EXIT_MS: f32 = 220.0;
    pub const SETTINGS_EXIT_SLIDE_X: f32 = -12.0;
    /// Slim image hover preview card popup delay (`160ms`) and entrance slide offset.
    pub const IMAGE_HOVER_DELAY_MS: u64 = 160;
    pub const IMAGE_HOVER_ENTER_MS: f32 = 150.0;
    pub const IMAGE_HOVER_SLIDE_X: f32 = 6.0;
    /// Capsule new-clip capture pulse duration (`240ms`).
    pub const CAPSULE_CAPTURE_PULSE_MS: u64 = 240;
    /// Tray context menu pop-in duration (`160ms`, `+6px -> 0`).
    pub const TRAY_MENU_ENTER_MS: f32 = 160.0;
    pub const TRAY_MENU_SLIDE_Y: f32 = 6.0;
}

/// Linearly interpolates between `a` and `b` at normalized progress `t`.
pub fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Evaluates `cubic-bezier(0.22, 1.0, 0.36, 1.0)` shared across window transitions.
pub fn ease_out_expo_cubic(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let mut u = t;
    for _ in 0..6 {
        let one_m = 1.0 - u;
        let bx = 3.0 * one_m * one_m * u * 0.22 + 3.0 * one_m * u * u * 0.36 + u * u * u;
        let dbx = 3.0 * one_m * one_m * 0.22
            + 6.0 * one_m * u * (0.36 - 0.22)
            + 3.0 * u * u * (1.0 - 0.36);
        if dbx.abs() < 1e-6 {
            break;
        }
        u = (u - (bx - t) / dbx).clamp(0.0, 1.0);
    }
    let one_m = 1.0 - u;
    (1.0 - one_m * one_m * one_m).clamp(0.0, 1.0)
}

/// Underdamped spring curve for capsule hover anticipation (`peak ~1.108`).
pub fn spring_overshoot(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let decay = (-6.2 * t).exp();
    1.0 - decay * (9.2 * t).cos()
}

/// Linearly interpolates two GPUI HSLA colors in linear RGBA space.
pub fn lerp_hsla(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let ra: Rgba = a.into();
    let rb: Rgba = b.into();
    Rgba {
        r: lerp_f32(ra.r, rb.r, t),
        g: lerp_f32(ra.g, rb.g, t),
        b: lerp_f32(ra.b, rb.b, t),
        a: lerp_f32(ra.a, rb.a, t),
    }
    .into()
}

/// Resolves the effective theme identifier from user preference and OS appearance.
pub fn resolve_theme_id(config: &AppConfig, appearance: WindowAppearance) -> ThemeId {
    let os_is_dark = matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    match config.portable.theme_mode {
        ThemeMode::System => {
            if os_is_dark {
                config.portable.dark_theme
            } else {
                config.portable.light_theme
            }
        }
        ThemeMode::AlwaysDark => config.portable.dark_theme,
        ThemeMode::AlwaysLight => config.portable.light_theme,
    }
}

/// Builds a minimal [`ComponentThemeConfig`] carrying explicit UI and monospace font families so
/// `gpui-component` never triggers its synthetic `gpui-kit-font-that-is-not-installed` probe.
fn build_seeded_component_theme_config(
    mode: ComponentThemeMode,
    ui_font: &str,
    mono_font: &str,
) -> Rc<ComponentThemeConfig> {
    let mut cfg = ComponentThemeConfig::default();
    cfg.mode = mode;
    cfg.font_family = Some(ui_font.to_owned().into());
    cfg.mono_font_family = Some(mono_font.to_owned().into());
    Rc::new(cfg)
}

/// Initializes `gpui-kit` with ClipboardX's explicit UI and embedded monospace fonts pre-seeded
/// on the global component theme so `gpui-component`'s default monospace probe never looks up
/// the synthetic missing font family (`gpui-kit-font-that-is-not-installed`) during window startup.
pub fn init_gpui_kit_with_fonts(cx: &mut App) {
    if !cx.has_global::<ComponentTheme>() {
        let ui_font = ui_font_family();
        let mono_font = mono_font_family();
        let mut theme = ComponentTheme::default();
        theme.font_family = ui_font.into();
        theme.mono_font_family = mono_font.into();
        theme.light_theme =
            build_seeded_component_theme_config(ComponentThemeMode::Light, ui_font, mono_font);
        theme.dark_theme =
            build_seeded_component_theme_config(ComponentThemeMode::Dark, ui_font, mono_font);
        cx.set_global(theme);
    }
    gpui_kit::init(cx);
    crate::init_borderless_window_root_keybindings(cx);
}

/// Synchronizes `gpui-component` global theme tokens so embedded controls
/// (`Input`, `Textarea`) render seamlessly inside borderless tonal surfaces.
pub fn sync_component_theme(palette: &ThemePalette, window: Option<&mut Window>, cx: &mut App) {
    let mode = if palette.is_dark {
        ComponentThemeMode::Dark
    } else {
        ComponentThemeMode::Light
    };
    let ui_font = ui_font_family();
    let mono_font = mono_font_family();
    if cx.has_global::<ComponentTheme>() {
        let theme = ComponentTheme::global_mut(cx);
        if theme.light_theme.font_family.as_deref() != Some(ui_font)
            || theme.light_theme.mono_font_family.as_deref() != Some(mono_font)
        {
            theme.light_theme =
                build_seeded_component_theme_config(ComponentThemeMode::Light, ui_font, mono_font);
        }
        if theme.dark_theme.font_family.as_deref() != Some(ui_font)
            || theme.dark_theme.mono_font_family.as_deref() != Some(mono_font)
        {
            theme.dark_theme =
                build_seeded_component_theme_config(ComponentThemeMode::Dark, ui_font, mono_font);
        }
    }
    ComponentTheme::change(mode, window, cx);
    let theme = ComponentTheme::global_mut(cx);
    theme.font_family = ui_font.into();
    theme.mono_font_family = mono_font.into();
    theme.background = gpui_kit::transparent_black();
    theme.tokens.background = gpui_kit::transparent_black().into();
    theme.foreground = palette.text_primary;
    theme.muted_foreground = palette.text_placeholder;
    theme.caret = palette.accent_blue;
    theme.selection = gpui_kit::Hsla {
        a: if palette.is_dark { 0.42 } else { 0.28 },
        ..palette.accent_blue
    };
    ComponentTheme::sync_base(cx);
    cx.refresh_windows();
}

/// WCAG 2.1 contrast ratio between two GPUI colors (1.0..=21.0).
pub fn wcag_contrast_ratio(a: Hsla, b: Hsla) -> f64 {
    fn linear(v: f32) -> f64 {
        let v = f64::from(v);
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }
    let a_rgba: Rgba = a.into();
    let b_rgba: Rgba = b.into();
    let lum = |c: Rgba| 0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b);
    let la = lum(a_rgba);
    let lb = lum(b_rgba);
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Converts a 24-bit [`RgbColor`] plus alpha into a GPUI `Hsla` color.
pub fn hex_to_hsla(color: RgbColor, alpha: f32) -> Hsla {
    let [r, g, b, a] = color.as_rgba_f32(alpha);
    Rgba { r, g, b, a }.into()
}

/// Converts a GPUI `Hsla` color back into an opaque 24-bit [`RgbColor`].
fn hsla_to_rgb(color: Hsla) -> RgbColor {
    let rgba: Rgba = color.into();
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    RgbColor::new(to_u8(rgba.r), to_u8(rgba.g), to_u8(rgba.b))
}

/// Parses `#RRGGBB` string colors for dynamic swatch tiles.
pub fn parse_hex_str_hsla(raw: &str) -> Option<Hsla> {
    let trimmed = raw.trim().strip_prefix('#')?;
    // Require exactly six ASCII hex digits; `from_str_radix` alone would accept a leading '+'.
    if trimmed.len() != 6 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let val = u32::from_str_radix(trimmed, 16).ok()?;
    Some(hex_to_hsla(RgbColor::from_hex(val), 1.0))
}

/// Extracts a color swatch `Hsla` from `preview_text` or `meta_json` without allocating a JSON DOM.
pub fn extract_color_swatch_hsla(preview_text: &str, meta_json: &str) -> Option<Hsla> {
    if let Some(c) = parse_hex_str_hsla(preview_text) {
        return Some(c);
    }
    let idx = meta_json.find("\"color_hex\"")?;
    let rest = meta_json[idx + "\"color_hex\"".len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    parse_hex_str_hsla(&rest[..end])
}

/// Picks crisp readable foreground text (dark or white) for a color swatch background.
pub fn contrasting_fg_for_hex(raw: &str) -> Hsla {
    let Some(trimmed) = raw.trim().strip_prefix('#') else {
        return hex_to_hsla(RgbColor::from_hex(0xFFFFFF), 1.0);
    };
    let Some(hex) = trimmed.get(..6) else {
        return hex_to_hsla(RgbColor::from_hex(0xFFFFFF), 1.0);
    };
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return hex_to_hsla(RgbColor::from_hex(0xFFFFFF), 1.0);
    }
    let Ok(val) = u32::from_str_radix(hex, 16) else {
        return hex_to_hsla(RgbColor::from_hex(0xFFFFFF), 1.0);
    };
    let color = RgbColor::from_hex(val);
    let lum = 0.2126 * (f32::from(color.r) / 255.0)
        + 0.7152 * (f32::from(color.g) / 255.0)
        + 0.0722 * (f32::from(color.b) / 255.0);
    if lum > 0.56 {
        hex_to_hsla(RgbColor::from_hex(0x0F172A), 1.0)
    } else {
        hex_to_hsla(RgbColor::from_hex(0xF8FAFC), 1.0)
    }
}

fn rgba_black(alpha: f32) -> Hsla {
    Rgba {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: alpha,
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ease_out_expo_cubic_matches_standard_bezier_curve() {
        assert_eq!(ease_out_expo_cubic(-0.5), 0.0);
        assert_eq!(ease_out_expo_cubic(0.0), 0.0);
        assert_eq!(ease_out_expo_cubic(1.0), 1.0);
        assert_eq!(ease_out_expo_cubic(1.5), 1.0);

        let mut prev = 0.0_f32;
        for step in 1..=20 {
            let t = step as f32 / 20.0;
            let y = ease_out_expo_cubic(t);
            assert!(y >= prev, "curve must be monotonic at t={t}: {y} < {prev}");
            assert!(y <= 1.0);
            prev = y;
        }
        let y25 = ease_out_expo_cubic(0.25);
        let y50 = ease_out_expo_cubic(0.50);
        assert!(y25 > 0.72 && y25 < 0.85, "unexpected y(0.25) = {y25}");
        assert!(y50 > 0.90 && y50 < 0.98, "unexpected y(0.50) = {y50}");
    }

    #[test]
    fn spring_overshoot_peaks_above_one_and_settles_at_one() {
        assert_eq!(spring_overshoot(0.0), 0.0);
        assert_eq!(spring_overshoot(1.0), 1.0);
        let peak = (1..100)
            .map(|i| spring_overshoot(i as f32 / 100.0))
            .fold(0.0_f32, f32::max);
        assert!(peak > 1.05 && peak < 1.16, "unexpected spring peak {peak}");
    }

    #[test]
    fn motion_spec_timings_and_glass_cache_match_expected_ranges() {
        assert_eq!(MotionSpec::DRAWER_COLLAPSE_MS, 180.0);
        assert_eq!(MotionSpec::DRAWER_EXPAND_MS, 180.0);
        assert_eq!(MotionSpec::FULL_EXPAND_MS, 180.0);
        assert_eq!(MotionSpec::CAPSULE_COLLAPSE_MS, 180.0);
        assert_eq!(MotionSpec::THEME_CROSSFADE_MS, 280.0);
        assert_eq!(MotionSpec::IMAGE_HOVER_DELAY_MS, 160);
        assert_eq!(MotionSpec::CAPSULE_CAPTURE_PULSE_MS, 240);

        let palette = ThemePalette::from_theme_id(ThemeId::ZedOneDark);
        let glass = GlassTokensCache::from_palette(&palette, 80);
        assert!((glass.opacity_factor - 0.8).abs() < 1e-4);
        assert!(glass.bg_window_glass.a >= 0.45 && glass.bg_window_glass.a <= 1.0);
        assert_eq!(palette.segmented_pill_shadows().len(), 1);
        assert_eq!(palette.popover_shadows().len(), 2);
        assert_eq!(palette.modal_menu_shadows().len(), 2);
    }

    #[test]
    fn counterexample_glass_cache_honors_low_opacity_settings_instead_of_flooring_at_45_percent() {
        let palette = ThemePalette::from_theme_id(ThemeId::ZedOneDark);
        for percent in [30u8, 35, 40, 44, 45, 60, 100] {
            let glass = GlassTokensCache::from_palette(&palette, percent);
            let expected = f32::from(percent) / 100.0;
            assert!(
                (glass.bg_window_glass.a - palette.bg_window.a * expected).abs() < 1e-4,
                "window glass alpha must follow the {percent}% setting, got {}",
                glass.bg_window_glass.a
            );
            assert!(
                (glass.opacity_factor - expected).abs() < 1e-4,
                "opacity factor must follow the {percent}% setting, got {}",
                glass.opacity_factor
            );
        }
        // Distinct low settings must stay distinguishable (the old 0.45 floor collapsed them).
        let low = GlassTokensCache::from_palette(&palette, 30);
        let higher = GlassTokensCache::from_palette(&palette, 44);
        assert!(low.bg_window_glass.a < higher.bg_window_glass.a);
        // Out-of-range values still clamp to the supported 30..100 slider range.
        assert!((GlassTokensCache::from_palette(&palette, 0).opacity_factor - 0.3).abs() < 1e-4);
        assert!((GlassTokensCache::from_palette(&palette, 250).opacity_factor - 1.0).abs() < 1e-4);
    }

    #[test]
    fn extract_color_swatch_hsla_parses_direct_hex_and_meta_json_without_alloc() {
        let direct = extract_color_swatch_hsla("#3B82F6", "{}");
        let from_meta =
            extract_color_swatch_hsla("rgb(59, 130, 246)", "{\"color_hex\":\"#3B82F6\"}");
        assert!(direct.is_some());
        assert_eq!(direct, from_meta);
        assert!(extract_color_swatch_hsla("not a color", "{}").is_none());
    }

    #[test]
    fn counterexample_custom_shadow_margin_never_blocks_wide_external_app_band_or_hard_clips() {
        let margin = cbx_domain::CUSTOM_SHADOW_MARGIN_LOGICAL;
        // Previously `52.0px` trapped cross-process mouse clicks in a wide invisible ring around
        // the panel, while `16.0px` popup margins hard-clipped a `39px` shadow reach.
        assert!(
            (12.0..=18.0).contains(&margin),
            "custom shadow margin must stay compact so adjacent app buttons remain clickable: {margin}"
        );
    }

    #[test]
    fn property_all_theme_window_and_popup_shadows_fit_strictly_inside_shadow_margin() {
        let margin = cbx_domain::CUSTOM_SHADOW_MARGIN_LOGICAL;
        for &theme_id in ThemeId::ALL {
            let palette = ThemePalette::from_theme_id(theme_id);
            for shadow in palette
                .window_shadows()
                .into_iter()
                .chain(palette.modal_menu_shadows())
                .chain(palette.popover_shadows())
            {
                let blur = f32::from(shadow.blur_radius);
                let spread = f32::from(shadow.spread_radius);
                let ox = f32::from(shadow.offset.x).abs();
                let oy = f32::from(shadow.offset.y).abs();
                let reach_x = ox + blur + spread;
                let reach_y = oy + blur + spread;
                assert!(
                    reach_x < margin - 2.0 && reach_y < margin - 2.0,
                    "shadow reach ({reach_x}, {reach_y}) exceeds margin {margin} for {theme_id:?}"
                );
            }
        }
    }

    #[test]
    fn counterexample_arch_cachyos_noto_cjk_sc_resolves_without_missing_noto_sans_sc_warning() {
        // Real CachyOS / Arch `noto-fonts-cjk` installation exposes `Noto Sans CJK SC`, not
        // `Noto Sans SC`; selecting `Noto Sans CJK SC` prevents repeated GPUI missing-font warns.
        let cachyos_fonts = [
            "DejaVu Sans",
            "Fira Code",
            "Inter",
            "Noto Sans CJK JP",
            "Noto Sans CJK SC",
            "Noto Serif CJK SC",
        ];
        assert_eq!(select_ui_font_family(&cachyos_fonts), "Noto Sans CJK SC");

        // Hosts with exact `Noto Sans SC` keep highest priority.
        let win_with_noto = ["Microsoft YaHei UI", "Noto Sans SC", "Inter"];
        assert_eq!(select_ui_font_family(&win_with_noto), "Noto Sans SC");

        // Minimal Linux with only embedded fonts resolves cleanly to `Inter`.
        let minimal_embedded = ["Fira Code", "Inter"];
        assert_eq!(select_ui_font_family(&minimal_embedded), "Inter");

        // Empty list falls back to default constant.
        let empty: [&str; 0] = [];
        assert_eq!(select_ui_font_family(&empty), "Noto Sans SC");
    }

    #[test]
    fn property_select_ui_font_family_is_order_independent_and_respects_priority() {
        let mut seed: u64 = 0x2026_1211_F077_0001;
        for _ in 0..256 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let mut installed: Vec<String> =
                vec!["DejaVu Sans".to_owned(), "Liberation Sans".to_owned()];
            let mut expected: Option<&'static str> = None;
            for (idx, &cand) in UI_FONT_FAMILY_CANDIDATES.iter().enumerate() {
                if ((seed >> (idx + 8)) & 1) != 0 {
                    if expected.is_none() {
                        expected = Some(cand);
                    }
                    // Mix ASCII case and surrounding whitespace to verify normalization.
                    let variant = if ((seed >> (idx + 24)) & 1) != 0 {
                        format!("  {}  ", cand.to_ascii_lowercase())
                    } else {
                        cand.to_owned()
                    };
                    installed.push(variant);
                }
            }
            // Deterministic Fisher-Yates shuffle to prove permutation invariance.
            for i in (1..installed.len()).rev() {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let j = (seed as usize) % (i + 1);
                installed.swap(i, j);
            }
            assert_eq!(
                select_ui_font_family(&installed),
                expected.unwrap_or(DEFAULT_UI_FONT_FAMILY)
            );
        }
    }

    #[test]
    fn counterexample_seeded_component_theme_config_sets_explicit_mono_and_ui_fonts() {
        // Explicit `mono_font_family` and `font_family` prevent `gpui-component` from falling back
        // to its synthetic `gpui-kit-font-that-is-not-installed` resolution probe on startup.
        let light = build_seeded_component_theme_config(
            ComponentThemeMode::Light,
            ui_font_family(),
            mono_font_family(),
        );
        let dark = build_seeded_component_theme_config(
            ComponentThemeMode::Dark,
            ui_font_family(),
            mono_font_family(),
        );
        assert_eq!(light.mode, ComponentThemeMode::Light);
        assert_eq!(dark.mode, ComponentThemeMode::Dark);
        assert_eq!(light.font_family.as_deref(), Some(ui_font_family()));
        assert_eq!(dark.font_family.as_deref(), Some(ui_font_family()));
        assert_eq!(light.mono_font_family.as_deref(), Some("Fira Code"));
        assert_eq!(dark.mono_font_family.as_deref(), Some("Fira Code"));
    }

    #[test]
    fn property_seeded_component_theme_config_never_uses_system_placeholder_or_default_mono() {
        for mode in [ComponentThemeMode::Light, ComponentThemeMode::Dark] {
            for &ui in UI_FONT_FAMILY_CANDIDATES {
                let cfg = build_seeded_component_theme_config(mode, ui, mono_font_family());
                let resolved_ui = cfg.font_family.as_deref().unwrap_or("");
                let resolved_mono = cfg.mono_font_family.as_deref().unwrap_or("");
                assert!(!resolved_ui.is_empty());
                assert_ne!(resolved_ui, ".SystemUIFont");
                assert_eq!(resolved_mono, "Fira Code");
                assert_ne!(resolved_mono, "DejaVu Sans Mono");
                assert_ne!(resolved_mono, "Consolas");
                assert_ne!(resolved_mono, "Menlo");
                assert_ne!(resolved_mono, "gpui-kit-font-that-is-not-installed");
            }
        }
    }

    #[test]
    fn glass_layered_tints_layers_keeps_controls_legible_and_accents_opaque() {
        let base = ThemePalette::from_theme_id(ThemeId::ALL[0]);
        let glass = base.glass_layered(0.5);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;

        assert!(close(glass.bg_window.a, 0.5));
        assert!(close(glass.bg_subcard.a, 0.5));
        assert!(close(glass.bg_recessed.a, 0.5));
        assert!(close(glass.bg_detail_well.a, 0.5));
        assert!(close(glass.bg_surface.a, 0.62));
        assert!(close(glass.bg_detail_pane.a, 0.62));
        assert!(close(glass.bg_hover.a, 0.7));
        assert!(close(glass.bg_control_secondary.a, 0.7));
        assert!(close(glass.bg_selected.a, 0.75));
        assert!(close(glass.accent_blue_soft.a, 0.75));
        assert!(close(glass.text_primary.a, 1.0));
        assert!(close(glass.accent_blue.a, 1.0));
    }

    #[test]
    fn glass_uniform_thins_detail_pane_clears_well_and_shares_one_alpha_elsewhere() {
        let base = ThemePalette::from_theme_id(ThemeId::ALL[0]);
        assert_eq!(base.bg_detail_pane, base.bg_surface);
        assert_eq!(base.bg_detail_well, base.bg_subcard);

        let glass = base.glass_uniform(0.5);
        let close = |a: f32, b: f32| (a - b).abs() < 1e-4;

        assert!(close(glass.bg_detail_pane.a, 0.2));
        assert!(close(glass.bg_detail_well.a, 0.0));
        for fill in [
            glass.bg_window,
            glass.bg_surface,
            glass.bg_subcard,
            glass.bg_recessed,
            glass.bg_control_secondary,
            glass.bg_hover,
            glass.bg_selected,
            glass.bg_keycap,
            glass.accent_blue_soft,
        ] {
            assert!(close(fill.a, 0.5));
        }
        assert!(close(glass.text_primary.a, 1.0));
        assert!(close(glass.accent_blue.a, 1.0));
    }

    #[test]
    fn glass_text_stays_legible_over_estimated_glass_backdrop() {
        for &theme_id in ThemeId::ALL {
            let base = ThemePalette::from_theme_id(theme_id);
            let backdrop = if base.is_dark {
                GLASS_BACKDROP_DARK
            } else {
                GLASS_BACKDROP_LIGHT
            };
            for glass in [base.glass_layered(0.2), base.glass_uniform(0.2)] {
                let eff_bg = backdrop.mix(hsla_to_rgb(base.bg_window), 0.2);
                assert!(hsla_to_rgb(glass.text_primary).contrast_ratio(eff_bg) >= 7.0);
                assert!(hsla_to_rgb(glass.text_secondary).contrast_ratio(eff_bg) >= 5.5);
                assert!(hsla_to_rgb(glass.text_tertiary).contrast_ratio(eff_bg) >= 4.5);
                assert!(hsla_to_rgb(glass.text_placeholder).contrast_ratio(eff_bg) >= 3.0);
            }
        }
    }
}

#[cfg(test)]
mod theme_sync_contrast_tests {
    use super::*;

    #[test]
    fn counterexample_contrasting_fg_for_hex_non_ascii_does_not_panic() {
        let result = std::panic::catch_unwind(|| contrasting_fg_for_hex("#中😀"));
        assert!(
            result.is_ok(),
            "contrasting_fg_for_hex must not panic on non-ASCII input"
        );
        let _ = contrasting_fg_for_hex("#RGB");
    }
}
