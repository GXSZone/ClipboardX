#![forbid(unsafe_code)]

//! Pure-safe GPUI visual primitives, Liquid Glass token derivation/caching,
//! curated local SVG/brand assets, physical springs, and unified UI scaling (`100%..=140%`).

pub mod components;
pub mod icons;
pub mod scale;
pub mod spring;
pub mod theme;

pub use components::{
    ClickCallback, close_circle_button, danger_action_button, divided_card, glass_card,
    keycap_badge, primary_cta_button, secondary_pill_button, section_header, segmented_control,
    setting_row, status_capsule, toggle_switch,
};
pub use icons::{
    AppIcon, BRAND_APP_ICON_PNG, BRAND_TRAY_ICON_PNG, CbxAssetSource, render_brand_mark,
    render_icon,
};
pub use scale::UiScale;
pub use spring::{SpringConfig, SpringState, ToggleMotion, ToggleSpringBank, ease_out_expo_cubic};
pub use theme::{
    GlassTokens, GlassTokensCache, ThemePalette, hex_to_hsla, lerp_f32, lerp_hsla,
    mono_font_family, register_embedded_fonts, resolve_theme_id, rgba_u8,
    theme_signature_for_config, ui_font_family, ui_weight_bold, vertical_gradient, with_alpha,
};
