use std::rc::Rc;

use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Background, BoxShadow, FontWeight, Hsla, Rgba, div, linear_color_stop,
    linear_gradient, point, px,
};

use crate::icons::{
    brand_app_icon, is_blind_dragging, reset_blind_drag_click_guard, was_blind_drag_consumed,
};
use crate::shell::dock::{CapsulePlacement, DockEdge};
use crate::theme::ThemePalette;

/// Logical dimensions for the docked idle liquid-glass edge strip (`16x56`) along left/right edges.
pub const CAPSULE_IDLE_WIDTH: f32 = 16.0;
pub const CAPSULE_IDLE_HEIGHT: f32 = 56.0;

/// Logical dimensions for the docked idle liquid-glass edge strip (`56x16`) along the top edge.
pub const CAPSULE_TOP_WIDTH: f32 = 56.0;
pub const CAPSULE_TOP_HEIGHT: f32 = 16.0;

/// Logical dimensions for the hovered, captured, or free-floating liquid-glass capsule (`44x66`).
pub const CAPSULE_EXPANDED_WIDTH: f32 = 44.0;
pub const CAPSULE_EXPANDED_HEIGHT: f32 = 66.0;

/// Logical dimensions for the top-docked hovered or captured liquid-glass capsule (`66x44`).
pub const CAPSULE_TOP_EXPANDED_WIDTH: f32 = 66.0;
pub const CAPSULE_TOP_EXPANDED_HEIGHT: f32 = 44.0;

/// Liquid Glass v2 outer corner radius (`20px`) used on exposed capsule edges.
pub const CAPSULE_CORNER_RADIUS: f32 = 20.0;

/// Duration of the capture-confirmation `+1` pulse feedback after a new clip arrives.
pub const CAPSULE_PULSE_MS: f32 = 1150.0;

/// Adaptive 4-corner radii for the wake capsule matching its active docking orientation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapsuleCornerRadii {
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right: f32,
    pub bottom_left: f32,
}

impl CapsuleCornerRadii {
    /// Returns `[top_left, top_right, bottom_right, bottom_left]` in Figma CSS corner order.
    #[cfg(test)]
    pub const fn as_array(self) -> [f32; 4] {
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
    }

    /// Shrinks every non-zero corner radius by `inset` so inner clipped layers hug a `1.5px` border.
    pub const fn inset(self, inset: f32) -> Self {
        Self {
            top_left: if self.top_left > inset {
                self.top_left - inset
            } else {
                0.0
            },
            top_right: if self.top_right > inset {
                self.top_right - inset
            } else {
                0.0
            },
            bottom_right: if self.bottom_right > inset {
                self.bottom_right - inset
            } else {
                0.0
            },
            bottom_left: if self.bottom_left > inset {
                self.bottom_left - inset
            } else {
                0.0
            },
        }
    }
}

/// Computes the 4-way adaptive corner radii for `placement` (Decision D-06):
/// - Right edge: `[20, 0, 0, 20]`
/// - Left edge: `[0, 20, 20, 0]`
/// - Top edge: `[0, 0, 20, 20]`
/// - Free floating: `[20, 20, 20, 20]`
pub const fn capsule_corner_radii(placement: CapsulePlacement) -> CapsuleCornerRadii {
    let r = CAPSULE_CORNER_RADIUS;
    match placement {
        CapsulePlacement::Docked {
            edge: DockEdge::Right,
            ..
        } => CapsuleCornerRadii {
            top_left: r,
            top_right: 0.0,
            bottom_right: 0.0,
            bottom_left: r,
        },
        CapsulePlacement::Docked {
            edge: DockEdge::Left,
            ..
        } => CapsuleCornerRadii {
            top_left: 0.0,
            top_right: r,
            bottom_right: r,
            bottom_left: 0.0,
        },
        CapsulePlacement::Docked {
            edge: DockEdge::Top,
            ..
        } => CapsuleCornerRadii {
            top_left: 0.0,
            top_right: 0.0,
            bottom_right: r,
            bottom_left: r,
        },
        CapsulePlacement::Free { .. } => CapsuleCornerRadii {
            top_left: r,
            top_right: r,
            bottom_right: r,
            bottom_left: r,
        },
    }
}

/// Three visual states of the Liquid Glass v2 wake capsule (Decision D-06).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsuleVisualState {
    /// Edge-docked resting glass bar (`16x56` or `56x16`) with centered `4x22` grip bar.
    Idle,
    /// Hovered, dragging, or free-floating expanded glass pill (`44x66` or `66x44`) with
    /// official `21x21` brand mark and `5x5` green status dot.
    Hover,
    /// New-clip capture pulse (`44x66` or `66x44`) with `21x21` brand mark and `#007AFF` `+1` pill.
    Captured,
}

/// Liquid optical glass material parameters for the mini-capsule shell.
pub struct CapsuleLiquidGlassStyle {
    pub bg: Background,
    pub border_color: Hsla,
    pub shadows: Vec<BoxShadow>,
}

fn rgba_hex(hex: u32, alpha: f32) -> Hsla {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha,
    }
    .into()
}

fn glass_gradient(top_left: Hsla, bottom_right: Hsla) -> Background {
    linear_gradient(
        135.0,
        linear_color_stop(top_left, 0.0),
        linear_color_stop(bottom_right, 1.0),
    )
}

/// Computes Liquid Glass v2 linear gradient, `1.5px` glass specular border, inset refraction
/// highlight, and edge-directed ambient drop shadow for the capsule's state and placement.
pub fn capsule_liquid_glass_style(
    placement: CapsulePlacement,
    state: CapsuleVisualState,
    is_dark: bool,
    dragging: bool,
    pulse_strength: f32,
) -> CapsuleLiquidGlassStyle {
    let pulse = pulse_strength.clamp(0.0, 1.0);
    let drop_x = match placement {
        CapsulePlacement::Docked {
            edge: DockEdge::Right,
            ..
        } => -5.0,
        CapsulePlacement::Docked {
            edge: DockEdge::Left,
            ..
        } => 5.0,
        CapsulePlacement::Docked {
            edge: DockEdge::Top,
            ..
        }
        | CapsulePlacement::Free { .. } => 0.0,
    };
    let inset_x = match placement {
        CapsulePlacement::Docked {
            edge: DockEdge::Right,
            ..
        } => 1.5,
        CapsulePlacement::Docked {
            edge: DockEdge::Left,
            ..
        } => -1.5,
        CapsulePlacement::Docked {
            edge: DockEdge::Top,
            ..
        }
        | CapsulePlacement::Free { .. } => 0.0,
    };

    if is_dark {
        let (bg, border_alpha, rim_alpha) = if dragging {
            (
                glass_gradient(rgba_hex(0x36415A, 0.86), rgba_hex(0x1C2434, 0.78)),
                0.28,
                0.26,
            )
        } else {
            match state {
                CapsuleVisualState::Idle => (
                    glass_gradient(rgba_hex(0x2D374B, 0.72), rgba_hex(0x19202F, 0.64)),
                    0.22,
                    0.22,
                ),
                CapsuleVisualState::Hover => (
                    glass_gradient(rgba_hex(0x394763, 0.86), rgba_hex(0x1F293D, 0.78)),
                    0.28,
                    0.26,
                ),
                CapsuleVisualState::Captured => (
                    glass_gradient(
                        rgba_hex(0x2B4366, 0.82 + 0.08 * pulse),
                        rgba_hex(0x1A2942, 0.74 + 0.08 * pulse),
                    ),
                    0.30,
                    0.28,
                ),
            }
        };
        let mut shadows = vec![
            BoxShadow {
                color: rgba_hex(0xFFFFFF, rim_alpha),
                offset: point(px(inset_x), px(1.5)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba_hex(0x000000, 0.36),
                offset: point(px(0.0), px(-1.0)),
                blur_radius: px(2.5),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba_hex(0x000000, 0.42),
                offset: point(px(drop_x), px(8.0)),
                blur_radius: px(18.0),
                spread_radius: px(-3.0),
                inset: false,
            },
            BoxShadow {
                color: rgba_hex(0x000000, 0.24),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(5.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ];
        if state == CapsuleVisualState::Captured && pulse > 0.02 {
            shadows.push(BoxShadow {
                color: rgba_hex(0x0A84FF, 0.28 * pulse),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(14.0),
                spread_radius: px(0.0),
                inset: false,
            });
        }
        CapsuleLiquidGlassStyle {
            bg,
            border_color: rgba_hex(0xFFFFFF, border_alpha),
            shadows,
        }
    } else {
        let bg = if dragging {
            glass_gradient(rgba_hex(0xFFFFFF, 0.90), rgba_hex(0xE8F1FF, 0.82))
        } else {
            match state {
                CapsuleVisualState::Idle => {
                    glass_gradient(rgba_hex(0xFFFFFF, 0.74), rgba_hex(0xEDF4FF, 0.64))
                }
                CapsuleVisualState::Hover => {
                    glass_gradient(rgba_hex(0xFFFFFF, 0.88), rgba_hex(0xEBF3FF, 0.80))
                }
                CapsuleVisualState::Captured => glass_gradient(
                    rgba_hex(0xFFFFFF, 0.88 + 0.06 * pulse),
                    rgba_hex(0xE2F0FF, 0.78 + 0.08 * pulse),
                ),
            }
        };
        let mut shadows = vec![
            BoxShadow {
                color: rgba_hex(0xFFFFFF, 0.95),
                offset: point(px(inset_x), px(1.5)),
                blur_radius: px(2.0),
                spread_radius: px(0.0),
                inset: true,
            },
            BoxShadow {
                color: rgba_hex(0x0A1A3D, 0.18),
                offset: point(px(drop_x), px(8.0)),
                blur_radius: px(18.0),
                spread_radius: px(-3.0),
                inset: false,
            },
            BoxShadow {
                color: rgba_hex(0x0A1A3D, 0.08),
                offset: point(px(0.0), px(2.0)),
                blur_radius: px(5.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ];
        if state == CapsuleVisualState::Captured && pulse > 0.02 {
            shadows.push(BoxShadow {
                color: rgba_hex(0x007AFF, 0.22 * pulse),
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(12.0),
                spread_radius: px(0.0),
                inset: false,
            });
        }
        CapsuleLiquidGlassStyle {
            bg,
            border_color: rgba_hex(0xFFFFFF, 0.98),
            shadows,
        }
    }
}

/// Inputs for rendering the 3-state Liquid Glass v2 wake capsule interior.
pub struct CapsuleRenderSpec<'a> {
    pub placement: CapsulePlacement,
    pub state: CapsuleVisualState,
    pub expand_t: f32,
    pub icon_scale: f32,
    pub badge_scale: f32,
    pub pulse_strength: f32,
    pub is_paused: bool,
    pub palette: &'a ThemePalette,
    pub on_expand: Rc<dyn Fn()>,
}

/// Renders the 3-state Liquid Glass v2 wake capsule interior:
/// - **Idle (`16x56` / `56x16`)**: centered `4x22` (or `22x4`) grip bar (`#111827@0.28`).
/// - **Hover (`44x66` / `66x44`)**: `21x21` official `Brand/Mark/CapsuleLight` + `5x5` green status dot.
/// - **Captured (`44x66` / `66x44`)**: `21x21` official brand mark + `#007AFF` `+1` pill badge.
pub fn render_idle_mini_capsule(spec: CapsuleRenderSpec<'_>) -> AnyElement {
    let CapsuleRenderSpec {
        placement,
        state,
        expand_t,
        icon_scale,
        badge_scale,
        pulse_strength,
        is_paused,
        palette,
        on_expand,
    } = spec;

    let is_horizontal = placement.is_horizontal();
    let t = expand_t.clamp(0.0, 1.0);
    let grip_opacity = (1.0 - t * 2.4).clamp(0.0, 1.0);
    let expanded_opacity = ((t - 0.22) / 0.78).clamp(0.0, 1.0);
    let icon_sz = (21.0 * icon_scale).clamp(17.0, 25.0);
    let show_captured = state == CapsuleVisualState::Captured || pulse_strength > 0.02;
    let b_scale = badge_scale.clamp(0.75, 1.24);

    let grip_color = if palette.is_dark {
        rgba_hex(0xFFFFFF, 0.40)
    } else {
        rgba_hex(0x111827, 0.28)
    };
    let (grip_w, grip_h) = if is_horizontal {
        (22.0, 4.0)
    } else {
        (4.0, 22.0)
    };

    let status_dot_color = if is_paused {
        palette.accent_amber
    } else {
        palette.accent_green
    };
    let badge_bg = palette.accent_blue;
    let badge_fg = palette.accent_on_primary;

    let mut root = div()
        .id("mini-capsule-idle")
        .relative()
        .cursor_pointer()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_mouse_up(gpui_kit::MouseButton::Left, move |_, _, _| {
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_expand();
            }
        });

    if grip_opacity > 0.01 {
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .opacity(grip_opacity)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(grip_w))
                        .h(px(grip_h))
                        .rounded(px(999.0))
                        .bg(grip_color),
                ),
        );
    }

    if expanded_opacity > 0.01 {
        let mut content = div()
            .opacity(expanded_opacity)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.0));
        if is_horizontal {
            content = content.flex_row();
        } else {
            content = content.flex_col();
        }

        let indicator: AnyElement = if show_captured {
            let badge_px = (5.5 * b_scale).clamp(4.0, 7.0);
            let badge_py = (1.5 * b_scale).clamp(1.0, 2.2);
            let badge_fs = (8.5 * b_scale).clamp(7.5, 10.2);
            let glow_alpha = (0.36 * pulse_strength.clamp(0.0, 1.0)).clamp(0.0, 0.36);
            div()
                .px(px(badge_px))
                .py(px(badge_py))
                .rounded(px(999.0))
                .bg(badge_bg)
                .shadow(vec![BoxShadow {
                    color: Hsla {
                        a: glow_alpha,
                        ..badge_bg
                    },
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .text_size(px(badge_fs))
                .line_height(px((badge_fs + 2.5).round()))
                .font_weight(FontWeight::BOLD)
                .text_color(badge_fg)
                .child("+1")
                .into_any_element()
        } else {
            div()
                .size(px(5.0))
                .rounded(px(999.0))
                .bg(status_dot_color)
                .into_any_element()
        };

        content = content.child(brand_app_icon(icon_sz)).child(indicator);

        root = root.child(content);
    }

    root.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_corner_radii_match_all_four_dock_orientations() {
        assert_eq!(
            capsule_corner_radii(CapsulePlacement::Docked {
                edge: DockEdge::Right,
                anchor_center: None,
            })
            .as_array(),
            [20.0, 0.0, 0.0, 20.0]
        );
        assert_eq!(
            capsule_corner_radii(CapsulePlacement::Docked {
                edge: DockEdge::Left,
                anchor_center: None,
            })
            .as_array(),
            [0.0, 20.0, 20.0, 0.0]
        );
        assert_eq!(
            capsule_corner_radii(CapsulePlacement::Docked {
                edge: DockEdge::Top,
                anchor_center: None,
            })
            .as_array(),
            [0.0, 0.0, 20.0, 20.0]
        );
        assert_eq!(
            capsule_corner_radii(CapsulePlacement::Free {
                vis_x: 320,
                vis_y: 240,
            })
            .as_array(),
            [20.0, 20.0, 20.0, 20.0]
        );
    }

    #[test]
    fn capsule_dimensions_match_three_state_liquid_glass_spec() {
        assert_eq!((CAPSULE_IDLE_WIDTH, CAPSULE_IDLE_HEIGHT), (16.0, 56.0));
        assert_eq!((CAPSULE_TOP_WIDTH, CAPSULE_TOP_HEIGHT), (56.0, 16.0));
        assert_eq!(
            (CAPSULE_EXPANDED_WIDTH, CAPSULE_EXPANDED_HEIGHT),
            (44.0, 66.0)
        );
        assert_eq!(
            (CAPSULE_TOP_EXPANDED_WIDTH, CAPSULE_TOP_EXPANDED_HEIGHT),
            (66.0, 44.0)
        );
        assert_eq!(CAPSULE_CORNER_RADIUS, 20.0);
    }
}
