//! Unified UI scaling factor (`100%..=140%`) applied consistently across every panel, sidebar,
//! settings detail page, and shared component primitive.

use cbx_model::AppConfig;
use gpui_kit::{Pixels, px};

/// Clamped global UI scale multiplier derived from `AppConfig::ui_scale_percent`.
///
/// Passing `UiScale` explicitly into every shared UI primitive guarantees that sidebars,
/// detail panes, cards, fonts, and controls scale strictly in lockstep with zero missed subviews.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UiScale(f32);

impl UiScale {
    /// Minimum supported UI scale factor (`100%`).
    pub const MIN: f32 = 1.0;
    /// Maximum supported UI scale factor (`140%`).
    pub const MAX: f32 = 1.4;

    /// Builds a validated scale factor from a raw multiplier clamped to `1.0..=1.4`.
    #[inline]
    pub fn new(factor: f32) -> Self {
        let clamped = if factor.is_finite() {
            factor.clamp(Self::MIN, Self::MAX)
        } else {
            Self::MIN
        };
        Self(clamped)
    }

    /// Builds a validated scale factor from an integer percentage (e.g. `100`, `115`, `125`, `140`).
    #[inline]
    pub fn from_percent(percent: u16) -> Self {
        Self::new(f32::from(percent) / 100.0)
    }

    /// Builds a validated scale factor directly from [`AppConfig`].
    #[inline]
    pub fn from_config(config: &AppConfig) -> Self {
        Self::from_percent(config.ui_scale_percent)
    }

    /// Returns the raw scale multiplier (`1.0..=1.4`).
    #[inline]
    pub const fn factor(self) -> f32 {
        self.0
    }

    /// Scales a base logical length in pixels and snaps to half-pixel increments for crisp rendering.
    #[inline]
    pub fn dim(self, base: f32) -> f32 {
        ((base * self.0) * 2.0).round() / 2.0
    }

    /// Scales a base logical length into GPUI [`Pixels`].
    #[inline]
    pub fn px(self, base: f32) -> Pixels {
        px(self.dim(base))
    }

    /// Scales a font size into GPUI [`Pixels`].
    #[inline]
    pub fn font(self, base: f32) -> Pixels {
        self.px(base)
    }

    /// Scales a corner radius into GPUI [`Pixels`].
    #[inline]
    pub fn radius(self, base: f32) -> Pixels {
        self.px(base)
    }
}

impl Default for UiScale {
    fn default() -> Self {
        Self(Self::MIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_scale_clamps_and_scales_consistently_at_140_percent() {
        assert_eq!(UiScale::from_percent(50).factor(), 1.0);
        assert_eq!(UiScale::from_percent(200).factor(), 1.4);

        let s100 = UiScale::from_percent(100);
        let s140 = UiScale::from_percent(140);
        assert_eq!(s100.dim(12.0), 12.0);
        assert_eq!(s140.dim(12.0), 17.0);
        assert!(s140.dim(14.0) > s100.dim(14.0));
        assert!(s140.dim(24.0) > s100.dim(24.0));
    }
}
