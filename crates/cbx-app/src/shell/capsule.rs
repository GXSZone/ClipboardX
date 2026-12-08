//! Borderless liquid optical glass dual-form capsule geometry, material, and 5-state rendering.

use std::rc::Rc;

pub use cbx_shell_fsm::{
    CAPSULE_IDLE_HEIGHT, CAPSULE_IDLE_WIDTH, CAPSULE_TOP_HEIGHT, CAPSULE_TOP_WIDTH,
};
use cbx_shell_fsm::{
    CapsulePlacement, CapsuleSnapOutcome, DockEdge, PasteQueueSnapshot, ScreenRect,
    compute_capsule_snap_after_drag_with_velocity,
};
use cbx_ui_primitives::{
    MotionSpec, ThemePalette, brand_app_icon, brand_capsule_mark, inter_font_family,
    is_blind_dragging, reset_blind_drag_click_guard, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Background, BoxShadow, FontWeight, Hsla, MouseButton, Rgba, Styled, div,
    linear_color_stop, linear_gradient, point, px,
};

/// Logical narrow thickness of the edge-docked half-hidden capsule (`22x58` vertical, `58x22` top).
pub const CAPSULE_HALF_THICKNESS: f32 = 22.0;

/// Logical narrow thickness of the edge-docked hover-peek capsule (`40x58` vertical, `58x40` top).
pub const CAPSULE_PEEK_THICKNESS: f32 = 40.0;

/// Logical long span of the edge-docked capsule (`58px`).
pub const CAPSULE_EDGE_SPAN: f32 = 58.0;

/// Logical width of the detached free-floating oval capsule (`38x58`).
pub const CAPSULE_FREE_WIDTH: f32 = 38.0;

/// Logical height of the detached free-floating oval capsule (`38x58`).
pub const CAPSULE_FREE_HEIGHT: f32 = 58.0;

/// Logical width of the capsule while blind-dragging (`40x61`).
pub const CAPSULE_DRAG_WIDTH: f32 = 40.0;

/// Logical height of the capsule while blind-dragging (`40x61`).
pub const CAPSULE_DRAG_HEIGHT: f32 = 61.0;

/// Corner radius applied to the two interior corners of an edge-docked capsule (`19px`).
pub const CAPSULE_EDGE_RADIUS: f32 = 19.0;

/// Full-pill corner radius applied to detached and blind-dragging oval forms (`999px`).
pub const CAPSULE_PILL_RADIUS: f32 = 999.0;

/// Logical screen-edge distance threshold (`<= 24px`) triggering magnetic snap back to half-docked form.
pub const CAPSULE_SNAP_DISTANCE_LOGICAL: f32 = 24.0;

/// Duration of the capture-confirmation pulse feedback after a new clip arrives (`240ms`).
pub const CAPSULE_PULSE_MS: f32 = MotionSpec::CAPSULE_CAPTURE_PULSE_MS as f32;

/// Diameter of the bottom blue capture-confirmation pulse dot (`5.5px`).
pub const CAPSULE_PULSE_DOT_SIZE: f32 = 5.5;

/// Thickness of the breathing edge-indicator bar inside the half-hidden docked capsule (`3.5px`).
pub const CAPSULE_INDICATOR_THICKNESS: f32 = 3.5;

/// Length of the breathing edge-indicator bar inside the half-hidden docked capsule (`22.0px`).
pub const CAPSULE_INDICATOR_SPAN: f32 = 22.0;

/// Corner radius of the breathing edge-indicator bar (`2.0px`).
pub const CAPSULE_INDICATOR_RADIUS: f32 = 2.0;

/// Minimum physical visual dimension enforced by OS native borderless window backends.
const MIN_NATIVE_VISUAL_PX: i32 = 24;

/// Active geometric form of the dual-form liquid frosted mini-capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsuleVisualForm {
    /// Flush against `edge` (`22x58` on left/right, `58x22` on top) with a breathing bar.
    DockedHalfHidden(DockEdge),
    /// Hover-peeked from `edge` (`40x58` on left/right, `58x40` on top) revealing the app icon.
    DockedHoverPeek(DockEdge),
    /// Detached free-floating full oval (`38x58`, `r = 999`) with the sapphire capsule mark.
    FreeOval,
    /// Active blind-drag oval (`40x61`, `r = 999`) snapping magnetically within `24px` of screen edges.
    BlindDragging,
}

impl CapsuleVisualForm {
    /// Resolves the active geometric form from placement, hover-peek state, and drag state.
    pub const fn resolve(
        placement: CapsulePlacement,
        edge_peeked: bool,
        blind_dragging: bool,
    ) -> Self {
        if blind_dragging {
            return Self::BlindDragging;
        }
        match placement {
            CapsulePlacement::Docked { edge, .. } => {
                if edge_peeked {
                    Self::DockedHoverPeek(edge)
                } else {
                    Self::DockedHalfHidden(edge)
                }
            }
            CapsulePlacement::Free { .. } => Self::FreeOval,
        }
    }

    /// Resting form for `placement` when neither hover-peeked nor blind-dragging.
    pub const fn resting_for_placement(placement: CapsulePlacement) -> Self {
        Self::resolve(placement, false, false)
    }

    /// Logical `(width, height)` of this capsule form.
    pub const fn logical_size(self) -> (f32, f32) {
        match self {
            Self::DockedHalfHidden(DockEdge::Left | DockEdge::Right) => {
                (CAPSULE_HALF_THICKNESS, CAPSULE_EDGE_SPAN)
            }
            Self::DockedHalfHidden(DockEdge::Top) => (CAPSULE_EDGE_SPAN, CAPSULE_HALF_THICKNESS),
            Self::DockedHoverPeek(DockEdge::Left | DockEdge::Right) => {
                (CAPSULE_PEEK_THICKNESS, CAPSULE_EDGE_SPAN)
            }
            Self::DockedHoverPeek(DockEdge::Top) => (CAPSULE_EDGE_SPAN, CAPSULE_PEEK_THICKNESS),
            Self::FreeOval => (CAPSULE_FREE_WIDTH, CAPSULE_FREE_HEIGHT),
            Self::BlindDragging => (CAPSULE_DRAG_WIDTH, CAPSULE_DRAG_HEIGHT),
        }
    }

    /// Per-corner radii `(top_left, top_right, bottom_right, bottom_left)` in logical pixels.
    pub const fn corner_radii(self) -> (f32, f32, f32, f32) {
        let r = CAPSULE_EDGE_RADIUS;
        match self {
            Self::DockedHalfHidden(DockEdge::Right) | Self::DockedHoverPeek(DockEdge::Right) => {
                (r, 0.0, 0.0, r)
            }
            Self::DockedHalfHidden(DockEdge::Left) | Self::DockedHoverPeek(DockEdge::Left) => {
                (0.0, r, r, 0.0)
            }
            Self::DockedHalfHidden(DockEdge::Top) | Self::DockedHoverPeek(DockEdge::Top) => {
                (0.0, 0.0, r, r)
            }
            Self::FreeOval | Self::BlindDragging => (
                CAPSULE_PILL_RADIUS,
                CAPSULE_PILL_RADIUS,
                CAPSULE_PILL_RADIUS,
                CAPSULE_PILL_RADIUS,
            ),
        }
    }

    /// Scalar corner radius reported to the native shadow hit-test configuration.
    pub const fn native_shadow_radius(self) -> f32 {
        CAPSULE_EDGE_RADIUS
    }

    /// Returns `true` when docked horizontally along the top monitor edge.
    pub const fn is_horizontal(self) -> bool {
        matches!(
            self,
            Self::DockedHalfHidden(DockEdge::Top) | Self::DockedHoverPeek(DockEdge::Top)
        )
    }

    /// Returns the docked screen edge when this form is attached to a monitor boundary.
    pub const fn docked_edge(self) -> Option<DockEdge> {
        match self {
            Self::DockedHalfHidden(edge) | Self::DockedHoverPeek(edge) => Some(edge),
            Self::FreeOval | Self::BlindDragging => None,
        }
    }
}

/// Applies explicit four-corner radii `(top_left, top_right, bottom_right, bottom_left)` onto `el`.
pub fn apply_capsule_corner_radii<E: Styled>(mut el: E, radii: (f32, f32, f32, f32)) -> E {
    let corners = &mut el.style().corner_radii;
    corners.top_left = Some(px(radii.0).into());
    corners.top_right = Some(px(radii.1).into());
    corners.bottom_right = Some(px(radii.2).into());
    corners.bottom_left = Some(px(radii.3).into());
    el
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.max(0.5)
    } else {
        1.0
    }
}

/// Physical visual `(width, height)` clamped to the native borderless window minimum (`24px`).
pub fn capsule_native_physical_size(form: CapsuleVisualForm, scale: f32) -> (i32, i32) {
    let s = sanitize_scale(scale);
    let (lw, lh) = form.logical_size();
    (
        ((lw * s).round() as i32).max(MIN_NATIVE_VISUAL_PX),
        ((lh * s).round() as i32).max(MIN_NATIVE_VISUAL_PX),
    )
}

/// Computes flush-edge or center-preserved physical visual bounds `(vis_x, vis_y, phys_w, phys_h)`
/// when transitioning between half-hidden, hover-peek, free-oval, and blind-dragging capsule forms.
pub fn compute_capsule_visual_bounds_for_form(
    form: CapsuleVisualForm,
    placement: CapsulePlacement,
    cur_rect: ScreenRect,
    work: ScreenRect,
    scale: f32,
) -> (i32, i32, i32, i32) {
    let (phys_w, phys_h) = capsule_native_physical_size(form, scale);
    let max_x = work.right.saturating_sub(phys_w).max(work.left);
    let max_y = work.bottom.saturating_sub(phys_h).max(work.top);

    match (form, placement) {
        (
            CapsuleVisualForm::DockedHalfHidden(DockEdge::Right)
            | CapsuleVisualForm::DockedHoverPeek(DockEdge::Right),
            CapsulePlacement::Docked { anchor_center, .. },
        ) => {
            let cy = anchor_center.unwrap_or_else(|| cur_rect.center_y());
            let vis_y = cy.saturating_sub(phys_h / 2).clamp(work.top, max_y);
            (max_x, vis_y, phys_w, phys_h)
        }
        (
            CapsuleVisualForm::DockedHalfHidden(DockEdge::Left)
            | CapsuleVisualForm::DockedHoverPeek(DockEdge::Left),
            CapsulePlacement::Docked { anchor_center, .. },
        ) => {
            let cy = anchor_center.unwrap_or_else(|| cur_rect.center_y());
            let vis_y = cy.saturating_sub(phys_h / 2).clamp(work.top, max_y);
            (work.left, vis_y, phys_w, phys_h)
        }
        (
            CapsuleVisualForm::DockedHalfHidden(DockEdge::Top)
            | CapsuleVisualForm::DockedHoverPeek(DockEdge::Top),
            CapsulePlacement::Docked { anchor_center, .. },
        ) => {
            let cx = anchor_center.unwrap_or_else(|| cur_rect.center_x());
            let vis_x = cx.saturating_sub(phys_w / 2).clamp(work.left, max_x);
            (vis_x, work.top, phys_w, phys_h)
        }
        _ => {
            let cx = cur_rect.center_x();
            let cy = cur_rect.center_y();
            let vis_x = cx.saturating_sub(phys_w / 2).clamp(work.left, max_x);
            let vis_y = cy.saturating_sub(phys_h / 2).clamp(work.top, max_y);
            (vis_x, vis_y, phys_w, phys_h)
        }
    }
}

/// Returns `true` when `cur_rect` lies within `<= 24px` (logical) of the left, right, or top
/// edge of `work`, indicating imminent magnetic edge-snap during blind-dragging.
pub fn is_within_magnetic_snap_zone(cur_rect: ScreenRect, work: ScreenRect, scale: f32) -> bool {
    let s = sanitize_scale(scale);
    let threshold_phys = (CAPSULE_SNAP_DISTANCE_LOGICAL * s).round() as i32;
    let dist_left = cur_rect.left.saturating_sub(work.left).max(0);
    let dist_right = work.right.saturating_sub(cur_rect.right).max(0);
    let dist_top = cur_rect.top.saturating_sub(work.top).max(0);
    dist_left <= threshold_phys || dist_right <= threshold_phys || dist_top <= threshold_phys
}

/// Resolves the settled dual-form capsule placement and physical bounds upon releasing a drag:
/// snaps flush to half-hidden edge form (`22x58` / `58x22`) when within `<= 24px` (or flicked),
/// and settles into the detached `38x58` full oval otherwise.
pub fn compute_dual_form_snap_after_drag(
    cur_rect: ScreenRect,
    work: ScreenRect,
    auto_edge_snap: bool,
    scale: f32,
    velocity_px_per_sec: (f32, f32),
) -> CapsuleSnapOutcome {
    let s = sanitize_scale(scale);
    let snap_phys = if auto_edge_snap {
        (CAPSULE_SNAP_DISTANCE_LOGICAL * s).round() as i32
    } else {
        0
    };
    let base = compute_capsule_snap_after_drag_with_velocity(
        cur_rect,
        work,
        0,
        snap_phys,
        s,
        velocity_px_per_sec,
    );
    match base.placement {
        CapsulePlacement::Docked { edge, .. } => {
            let form = CapsuleVisualForm::DockedHalfHidden(edge);
            let base_rect = ScreenRect::new(
                base.vis_x,
                base.vis_y,
                base.vis_x.saturating_add(base.phys_w),
                base.vis_y.saturating_add(base.phys_h),
            );
            let (vis_x, vis_y, phys_w, phys_h) =
                compute_capsule_visual_bounds_for_form(form, base.placement, base_rect, work, s);
            let updated_anchor = match edge {
                DockEdge::Left | DockEdge::Right => Some(vis_y.saturating_add(phys_h / 2)),
                DockEdge::Top => Some(vis_x.saturating_add(phys_w / 2)),
            };
            CapsuleSnapOutcome {
                vis_x,
                vis_y,
                phys_w,
                phys_h,
                placement: CapsulePlacement::Docked {
                    edge,
                    anchor_center: updated_anchor,
                },
            }
        }
        CapsulePlacement::Free { .. } => base,
    }
}

/// Refines a panel-to-capsule collapse target so docked placements morph directly into the
/// flush-edge half-hidden footprint (`22x58` or `58x22`) while free placements morph into `38x58`.
pub fn refine_collapse_target_for_dual_form(
    placement: CapsulePlacement,
    work: ScreenRect,
    panel_end_origin: (i32, i32),
    base_cap_origin: (i32, i32),
    base_cap_logical: (f32, f32),
    scale: f32,
) -> ((i32, i32), f32, f32, f32, f32) {
    let s = sanitize_scale(scale);
    let form = CapsuleVisualForm::resting_for_placement(placement);
    let (cap_w, cap_h) = form.logical_size();
    let (phys_w, phys_h) = capsule_native_physical_size(form, s);
    let (base_phys_w, base_phys_h) = (
        (base_cap_logical.0 * s).round() as i32,
        (base_cap_logical.1 * s).round() as i32,
    );
    let base_rect = ScreenRect::new(
        base_cap_origin.0,
        base_cap_origin.1,
        base_cap_origin.0.saturating_add(base_phys_w),
        base_cap_origin.1.saturating_add(base_phys_h),
    );

    let (cap_x, cap_y) = match placement {
        CapsulePlacement::Docked { .. } => {
            let (vx, vy, _, _) =
                compute_capsule_visual_bounds_for_form(form, placement, base_rect, work, s);
            let _ = phys_h;
            (vx, vy)
        }
        CapsulePlacement::Free { .. } => base_cap_origin,
    };

    let mut to_local_x = (cap_x - panel_end_origin.0) as f32 / s;
    if matches!(
        placement,
        CapsulePlacement::Docked {
            edge: DockEdge::Right,
            ..
        }
    ) {
        let extra_logical = (phys_w as f32 / s - cap_w).max(0.0);
        to_local_x += extra_logical;
    }
    let to_local_y = (cap_y - panel_end_origin.1) as f32 / s;
    ((cap_x, cap_y), to_local_x, to_local_y, cap_w, cap_h)
}

/// Borderless liquid optical glass material parameters for the mini-capsule shell.
pub struct CapsuleLiquidGlassStyle {
    pub bg: Background,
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

fn vertical_glass_gradient(top: Hsla, bottom: Hsla) -> Background {
    linear_gradient(
        180.0,
        linear_color_stop(top, 0.0),
        linear_color_stop(bottom, 1.0),
    )
}

/// Computes borderless frosted glass linear gradient, inset specular refraction shadows,
/// and ambient drop shadows for the active capsule form, magnetic proximity, and capture pulse.
pub fn capsule_liquid_glass_style(
    is_dark: bool,
    form: CapsuleVisualForm,
    near_snap_edge: bool,
    pulse_strength: f32,
) -> CapsuleLiquidGlassStyle {
    let pulse = pulse_strength.clamp(0.0, 1.0);
    let highlighted = matches!(form, CapsuleVisualForm::DockedHoverPeek(_))
        || (matches!(form, CapsuleVisualForm::BlindDragging) && near_snap_edge)
        || pulse > 0.01;

    if is_dark {
        if highlighted {
            let glow_boost = if pulse > 0.01 { pulse } else { 1.0 };
            CapsuleLiquidGlassStyle {
                bg: vertical_glass_gradient(
                    rgba_hex(0x34415A, 0.72 + 0.08 * glow_boost),
                    rgba_hex(0x1B2333, 0.54 + 0.08 * glow_boost),
                ),
                shadows: vec![
                    BoxShadow {
                        color: rgba_hex(0xE0F2FE, 0.34),
                        offset: point(px(0.0), px(1.5)),
                        blur_radius: px(2.5),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: rgba_hex(0x3B82F6, 0.22),
                        offset: point(px(0.0), px(-1.5)),
                        blur_radius: px(3.5),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: rgba_hex(0x3B82F6, 0.24 * glow_boost),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(14.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: rgba_hex(0x000000, 0.38),
                        offset: point(px(0.0), px(7.0)),
                        blur_radius: px(16.0),
                        spread_radius: px(-1.0),
                        inset: false,
                    },
                ],
            }
        } else if matches!(form, CapsuleVisualForm::DockedHalfHidden(_)) {
            CapsuleLiquidGlassStyle {
                bg: vertical_glass_gradient(rgba_hex(0x283246, 0.72), rgba_hex(0x141923, 0.50)),
                shadows: vec![
                    BoxShadow {
                        color: rgba_hex(0xFFFFFF, 0.24),
                        offset: point(px(0.0), px(1.5)),
                        blur_radius: px(2.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: rgba_hex(0x000000, 0.36),
                        offset: point(px(0.0), px(-1.5)),
                        blur_radius: px(3.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: rgba_hex(0x000000, 0.34),
                        offset: point(px(0.0), px(8.0)),
                        blur_radius: px(18.0),
                        spread_radius: px(-2.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: rgba_hex(0x000000, 0.20),
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(6.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ],
            }
        } else {
            CapsuleLiquidGlassStyle {
                bg: vertical_glass_gradient(rgba_hex(0x2A3448, 0.72), rgba_hex(0x151A25, 0.50)),
                shadows: vec![
                    BoxShadow {
                        color: rgba_hex(0xFFFFFF, 0.24),
                        offset: point(px(0.0), px(1.0)),
                        blur_radius: px(1.5),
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
                        color: rgba_hex(0xFFFFFF, 0.10),
                        offset: point(px(1.0), px(0.0)),
                        blur_radius: px(1.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: rgba_hex(0x000000, 0.38),
                        offset: point(px(0.0), px(10.0)),
                        blur_radius: px(22.0),
                        spread_radius: px(-4.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: rgba_hex(0x000000, 0.22),
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(6.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ],
            }
        }
    } else if highlighted {
        let boost = if matches!(form, CapsuleVisualForm::DockedHoverPeek(_)) || near_snap_edge {
            1.0
        } else {
            pulse
        };
        CapsuleLiquidGlassStyle {
            bg: vertical_glass_gradient(
                rgba_hex(0xFFFFFF, 0.72 + 0.08 * boost),
                rgba_hex(0xDCE8FA, 0.48 + 0.10 * boost),
            ),
            shadows: vec![
                BoxShadow {
                    color: rgba_hex(0xFFFFFF, 0.96),
                    offset: point(px(0.0), px(1.5)),
                    blur_radius: px(2.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0x2563EB, 0.14 * boost),
                    offset: point(px(0.0), px(-1.5)),
                    blur_radius: px(3.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0x2563EB, 0.18 * boost),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(14.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_hex(0x0F172A, 0.11),
                    offset: point(px(0.0), px(7.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(-1.0),
                    inset: false,
                },
            ],
        }
    } else if matches!(form, CapsuleVisualForm::DockedHalfHidden(_)) {
        CapsuleLiquidGlassStyle {
            bg: vertical_glass_gradient(rgba_hex(0xFFFFFF, 0.72), rgba_hex(0xDCE8FA, 0.48)),
            shadows: vec![
                BoxShadow {
                    color: rgba_hex(0xFFFFFF, 0.92),
                    offset: point(px(0.0), px(1.5)),
                    blur_radius: px(2.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0x0F172A, 0.10),
                    offset: point(px(0.0), px(-1.5)),
                    blur_radius: px(3.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0x0F172A, 0.12),
                    offset: point(px(0.0), px(8.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(-2.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_hex(0x0F172A, 0.06),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ],
        }
    } else {
        CapsuleLiquidGlassStyle {
            bg: vertical_glass_gradient(rgba_hex(0xFFFFFF, 0.72), rgba_hex(0xDCE8FA, 0.48)),
            shadows: vec![
                BoxShadow {
                    color: rgba_hex(0xFFFFFF, 0.92),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0x0F1729, 0.10),
                    offset: point(px(0.0), px(-1.0)),
                    blur_radius: px(2.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0xFFFFFF, 0.45),
                    offset: point(px(1.0), px(0.0)),
                    blur_radius: px(1.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: rgba_hex(0x0F1729, 0.17),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(22.0),
                    spread_radius: px(-4.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_hex(0x0F1729, 0.08),
                    offset: point(px(0.0), px(2.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ],
        }
    }
}

/// Formats the compact badge text (e.g. `"2/5"` or `"REC"`) and tone (`true` = recording amber,
/// `false` = pending sapphire blue) for the standby floating capsule when the sequential paste
/// queue is active.
pub fn format_capsule_queue_badge(queue_snap: PasteQueueSnapshot) -> Option<(String, bool)> {
    if !queue_snap.is_active() {
        return None;
    }
    if queue_snap.has_pending_items() {
        let (cur, total) = queue_snap.badge_fraction();
        Some((format!("{cur}/{total}"), queue_snap.capture_recording))
    } else {
        Some(("REC".to_owned(), true))
    }
}

/// Renders the inner content of the dual-form liquid frosted mini-capsule:
/// top specular sheen arc, edge-docked breathing indicator bar or layered brand icon/mark,
/// live sequential paste queue progress badge, blind-drag click guard, and `240ms` `5.5x5.5`
/// blue capture-confirmation pulse dot.
pub fn render_idle_mini_capsule(
    form: CapsuleVisualForm,
    icon_scale: f32,
    icon_opacity: f32,
    pulse_strength: f32,
    queue_snap: PasteQueueSnapshot,
    palette: &ThemePalette,
    on_expand: Rc<dyn Fn()>,
) -> AnyElement {
    let pulse = pulse_strength.clamp(0.0, 1.0);
    let is_horizontal = form.is_horizontal();
    let queue_badge = format_capsule_queue_badge(queue_snap);
    let has_queue_badge = queue_badge.is_some();

    let (sheen_top, sheen_left, sheen_w, sheen_h, sheen_alpha_light) = match form {
        CapsuleVisualForm::DockedHalfHidden(DockEdge::Top) => (-4.0, -2.0, 62.0, 14.0, 0.90),
        CapsuleVisualForm::DockedHalfHidden(_) => (-4.0, -1.1, 25.3, 16.0, 0.90),
        CapsuleVisualForm::DockedHoverPeek(DockEdge::Top) => (-4.0, -3.0, 64.0, 16.0, 0.90),
        CapsuleVisualForm::DockedHoverPeek(_) => (-4.0, -2.0, 46.0, 16.0, 0.90),
        CapsuleVisualForm::FreeOval | CapsuleVisualForm::BlindDragging => {
            if pulse > 0.02 {
                (-4.0, -1.9, 43.7, 16.0, 0.90)
            } else {
                (2.0, 6.0, 27.0, 17.0, 0.65)
            }
        }
    };
    let sheen_top_alpha = if palette.is_dark {
        sheen_alpha_light * 0.25
    } else {
        sheen_alpha_light
    };
    let sheen_bg = linear_gradient(
        180.0,
        linear_color_stop(rgba_hex(0xFFFFFF, sheen_top_alpha), 0.0),
        linear_color_stop(rgba_hex(0xFFFFFF, 0.0), 1.0),
    );

    let center_content: AnyElement = match form {
        CapsuleVisualForm::DockedHalfHidden(edge) => {
            let bar_alpha = (0.55 + 0.35 * pulse).clamp(0.0, 1.0);
            let bar_color = if palette.is_dark {
                rgba_hex(0x60A5FA, bar_alpha)
            } else {
                rgba_hex(0x2563EB, bar_alpha)
            };
            let (bar_top, bar_span) = if has_queue_badge {
                (37.0, 12.0)
            } else {
                (18.0, CAPSULE_INDICATOR_SPAN)
            };
            match edge {
                DockEdge::Right => div()
                    .absolute()
                    .left(px(if has_queue_badge { 9.0 } else { 7.0 }))
                    .top(px(bar_top))
                    .w(px(CAPSULE_INDICATOR_THICKNESS))
                    .h(px(bar_span))
                    .rounded(px(CAPSULE_INDICATOR_RADIUS))
                    .bg(bar_color)
                    .into_any_element(),
                DockEdge::Left => div()
                    .absolute()
                    .right(px(if has_queue_badge { 9.0 } else { 7.0 }))
                    .top(px(bar_top))
                    .w(px(CAPSULE_INDICATOR_THICKNESS))
                    .h(px(bar_span))
                    .rounded(px(CAPSULE_INDICATOR_RADIUS))
                    .bg(bar_color)
                    .into_any_element(),
                DockEdge::Top => div()
                    .absolute()
                    .bottom(px(if has_queue_badge { 3.5 } else { 7.0 }))
                    .left(px(if has_queue_badge { 23.0 } else { 18.0 }))
                    .w(px(if has_queue_badge {
                        12.0
                    } else {
                        CAPSULE_INDICATOR_SPAN
                    }))
                    .h(px(CAPSULE_INDICATOR_THICKNESS))
                    .rounded(px(CAPSULE_INDICATOR_RADIUS))
                    .bg(bar_color)
                    .into_any_element(),
            }
        }
        CapsuleVisualForm::DockedHoverPeek(_) => {
            let sz = (if has_queue_badge { 18.0 } else { 20.0 } * icon_scale).clamp(15.0, 24.0);
            div()
                .when(has_queue_badge && !is_horizontal, |el| el.pb(px(12.0)))
                .opacity(icon_opacity.clamp(0.0, 1.0))
                .flex()
                .items_center()
                .justify_center()
                .child(brand_app_icon(sz))
                .into_any_element()
        }
        CapsuleVisualForm::FreeOval | CapsuleVisualForm::BlindDragging => {
            if pulse > 0.02 {
                let sz = (if has_queue_badge { 18.0 } else { 20.0 } * icon_scale).clamp(15.0, 24.0);
                div()
                    .when(has_queue_badge, |el| el.pb(px(12.0)))
                    .opacity(icon_opacity.clamp(0.0, 1.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(brand_app_icon(sz))
                    .into_any_element()
            } else {
                let sz = (if has_queue_badge { 19.0 } else { 22.0 } * icon_scale).clamp(16.0, 25.0);
                div()
                    .when(has_queue_badge, |el| el.pb(px(12.0)))
                    .opacity(icon_opacity.clamp(0.0, 1.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(brand_capsule_mark(sz, palette.is_dark))
                    .into_any_element()
            }
        }
    };

    let pulse_dot_color = if palette.is_dark {
        rgba_hex(0x38BDF8, pulse)
    } else {
        rgba_hex(0x2563EB, pulse)
    };
    let pulse_glow_color = if palette.is_dark {
        rgba_hex(0x38BDF8, 0.55 * pulse)
    } else {
        rgba_hex(0x2563EB, 0.55 * pulse)
    };

    let root = apply_capsule_corner_radii(
        div()
            .id("mini-capsule-idle")
            .relative()
            .cursor_pointer()
            .size_full()
            .flex()
            .items_center()
            .justify_center(),
        form.corner_radii(),
    );

    root.on_mouse_down(MouseButton::Left, |_, _, _| {
        reset_blind_drag_click_guard();
    })
    .on_mouse_up(MouseButton::Left, move |_, _, _| {
        if !is_blind_dragging() && !was_blind_drag_consumed() {
            on_expand();
        }
    })
    .child(
        div()
            .absolute()
            .top(px(sheen_top))
            .left(px(sheen_left))
            .w(px(sheen_w))
            .h(px(sheen_h))
            .rounded(px(999.0))
            .bg(sheen_bg),
    )
    .child(center_content)
    .when_some(queue_badge, |el, (badge_text, is_amber)| {
        let (badge_bg, badge_fg) = if is_amber {
            if palette.is_dark {
                (rgba_hex(0xF59E0B, 0.90), rgba_hex(0x0F172A, 1.0))
            } else {
                (palette.accent_amber_soft, palette.accent_amber_ink)
            }
        } else if palette.is_dark {
            (rgba_hex(0x2563EB, 0.92), rgba_hex(0xFFFFFF, 1.0))
        } else {
            (palette.accent_blue_soft, palette.accent_blue)
        };
        let is_narrow_vertical = matches!(
            form,
            CapsuleVisualForm::DockedHalfHidden(DockEdge::Left | DockEdge::Right)
        );
        let font_sz = if is_narrow_vertical {
            if badge_text.len() >= 4 { 6.8 } else { 7.6 }
        } else {
            8.0
        };
        let pill = div()
            .id("mini-capsule-queue-badge")
            .debug_selector(|| "mini-capsule-queue-badge".to_owned())
            .h(px(13.0))
            .px(px(if is_narrow_vertical { 2.5 } else { 4.5 }))
            .rounded(px(if is_narrow_vertical { 4.5 } else { 999.0 }))
            .bg(badge_bg)
            .flex()
            .items_center()
            .justify_center()
            .font_family(inter_font_family())
            .text_size(px(font_sz))
            .line_height(px(10.0))
            .font_weight(FontWeight::BOLD)
            .text_color(badge_fg)
            .child(badge_text);

        match form {
            CapsuleVisualForm::DockedHalfHidden(DockEdge::Left | DockEdge::Right) => el.child(
                div()
                    .absolute()
                    .top(px(14.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(pill),
            ),
            CapsuleVisualForm::DockedHalfHidden(DockEdge::Top) => el.child(
                div()
                    .absolute()
                    .top(px(3.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(pill),
            ),
            CapsuleVisualForm::DockedHoverPeek(DockEdge::Top) => el.child(
                div()
                    .absolute()
                    .right(px(4.0))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(pill),
            ),
            _ => el.child(
                div()
                    .absolute()
                    .bottom(px(4.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(pill),
            ),
        }
    })
    .when(pulse > 0.02 && !has_queue_badge, |el| {
        let dot = div()
            .size(px(CAPSULE_PULSE_DOT_SIZE))
            .rounded(px(999.0))
            .bg(pulse_dot_color)
            .shadow(vec![BoxShadow {
                color: pulse_glow_color,
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(4.0),
                spread_radius: px(0.0),
                inset: false,
            }]);
        if is_horizontal {
            el.child(
                div()
                    .absolute()
                    .right(px(5.5))
                    .top_0()
                    .bottom_0()
                    .flex()
                    .items_center()
                    .child(dot),
            )
        } else {
            el.child(
                div()
                    .absolute()
                    .bottom(px(5.5))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(dot),
            )
        }
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_visual_forms_match_exact_dual_form_dimensions_and_corner_radii() {
        let right_half = CapsuleVisualForm::DockedHalfHidden(DockEdge::Right);
        assert_eq!(right_half.logical_size(), (22.0, 58.0));
        assert_eq!(right_half.corner_radii(), (19.0, 0.0, 0.0, 19.0));

        let left_half = CapsuleVisualForm::DockedHalfHidden(DockEdge::Left);
        assert_eq!(left_half.logical_size(), (22.0, 58.0));
        assert_eq!(left_half.corner_radii(), (0.0, 19.0, 19.0, 0.0));

        let top_half = CapsuleVisualForm::DockedHalfHidden(DockEdge::Top);
        assert_eq!(top_half.logical_size(), (58.0, 22.0));
        assert_eq!(top_half.corner_radii(), (0.0, 0.0, 19.0, 19.0));

        let right_peek = CapsuleVisualForm::DockedHoverPeek(DockEdge::Right);
        assert_eq!(right_peek.logical_size(), (40.0, 58.0));
        assert_eq!(right_peek.corner_radii(), (19.0, 0.0, 0.0, 19.0));

        let top_peek = CapsuleVisualForm::DockedHoverPeek(DockEdge::Top);
        assert_eq!(top_peek.logical_size(), (58.0, 40.0));
        assert_eq!(top_peek.corner_radii(), (0.0, 0.0, 19.0, 19.0));

        assert_eq!(CapsuleVisualForm::FreeOval.logical_size(), (38.0, 58.0));
        assert_eq!(
            CapsuleVisualForm::FreeOval.corner_radii(),
            (999.0, 999.0, 999.0, 999.0)
        );

        assert_eq!(
            CapsuleVisualForm::BlindDragging.logical_size(),
            (40.0, 61.0)
        );
        assert_eq!(
            CapsuleVisualForm::BlindDragging.corner_radii(),
            (999.0, 999.0, 999.0, 999.0)
        );
        assert_eq!(CAPSULE_PULSE_MS, 240.0);
        assert_eq!(CAPSULE_PULSE_DOT_SIZE, 5.5);
    }

    #[test]
    fn magnetic_snap_engages_within_24px_and_detaches_to_free_oval_beyond_24px() {
        let work = ScreenRect::new(0, 0, 1920, 1080);

        // Released 20px from right screen edge -> magnetically snaps flush to right half-hidden form.
        let near_right = ScreenRect::new(1860, 400, 1900, 461);
        assert!(is_within_magnetic_snap_zone(near_right, work, 1.0));
        let snapped = compute_dual_form_snap_after_drag(near_right, work, true, 1.0, (0.0, 0.0));
        assert!(matches!(
            snapped.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Right,
                ..
            }
        ));
        assert_eq!(snapped.vis_x + snapped.phys_w, 1920);
        assert_eq!(snapped.phys_h, 58);

        // Released 40px from right screen edge (> 24px) -> detaches as 38x58 free oval.
        let detached = ScreenRect::new(1840, 400, 1880, 461);
        assert!(!is_within_magnetic_snap_zone(detached, work, 1.0));
        let free = compute_dual_form_snap_after_drag(detached, work, true, 1.0, (0.0, 0.0));
        assert!(matches!(free.placement, CapsulePlacement::Free { .. }));
        assert_eq!((free.phys_w, free.phys_h), (38, 58));
    }

    #[test]
    fn capsule_queue_badge_formats_fraction_and_recording_states() {
        assert_eq!(
            format_capsule_queue_badge(PasteQueueSnapshot::default()),
            None
        );
        assert_eq!(
            format_capsule_queue_badge(PasteQueueSnapshot {
                capture_recording: false,
                cursor: 1,
                total: 5,
            }),
            Some(("2/5".to_owned(), false))
        );
        assert_eq!(
            format_capsule_queue_badge(PasteQueueSnapshot {
                capture_recording: true,
                cursor: 0,
                total: 0,
            }),
            Some(("REC".to_owned(), true))
        );
        assert_eq!(
            format_capsule_queue_badge(PasteQueueSnapshot {
                capture_recording: true,
                cursor: 0,
                total: 3,
            }),
            Some(("1/3".to_owned(), true))
        );
    }
}
