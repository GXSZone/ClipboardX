//! Cross-platform 3-edge (`Left` / `Right` / `Top`) magnetic docking and geometry planning
//! for the floating mini-capsule and main panel.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::shell::capsule::{
    CAPSULE_EXPANDED_HEIGHT, CAPSULE_EXPANDED_WIDTH, CAPSULE_IDLE_HEIGHT, CAPSULE_IDLE_WIDTH,
    CAPSULE_TOP_EXPANDED_HEIGHT, CAPSULE_TOP_EXPANDED_WIDTH, CAPSULE_TOP_HEIGHT, CAPSULE_TOP_WIDTH,
};

/// Snaps a logical coordinate or dimension onto the exact physical display pixel grid for `scale`
/// (`round(logical * scale) / scale`), eliminating sub-pixel 1px edge blur on fractional HiDPI
/// monitors (`125%`, `150%`, `175%`).
#[inline]
pub fn snap_to_physical_px(logical: f32, scale: f32) -> f32 {
    if !logical.is_finite() {
        return 0.0;
    }
    let s = if scale.is_finite() {
        scale.max(0.5)
    } else {
        1.0
    };
    (logical * s).round() / s
}

/// Sliding-window pointer velocity estimator for magnetic flick-to-dock gestures.
#[derive(Debug, Default)]
pub struct DragVelocityTracker {
    samples: VecDeque<((i32, i32), Instant)>,
}

impl DragVelocityTracker {
    const WINDOW_MS: u64 = 90;
    const STALE_MS: u64 = 110;
    const MAX_SAMPLES: usize = 12;

    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }

    /// Records a physical screen cursor sample at `now`.
    pub fn record(&mut self, pos: (i32, i32), now: Instant) {
        let cutoff = Duration::from_millis(Self::WINDOW_MS);
        while let Some(&(_, ts)) = self.samples.front() {
            if now.saturating_duration_since(ts) > cutoff {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        if self.samples.len() >= Self::MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back((pos, now));
    }

    /// Computes release velocity `(vx, vy)` in physical pixels per second, returning `(0.0, 0.0)`
    /// if the pointer paused before release or lacked sufficient motion history.
    pub fn velocity_px_per_sec(&self, now: Instant) -> (f32, f32) {
        let (Some(&((x0, y0), t0)), Some(&((x1, y1), t1))) =
            (self.samples.front(), self.samples.back())
        else {
            return (0.0, 0.0);
        };
        if now.saturating_duration_since(t1) > Duration::from_millis(Self::STALE_MS) {
            return (0.0, 0.0);
        }
        let dt = t1.saturating_duration_since(t0).as_secs_f32();
        if dt < 0.004 {
            return (0.0, 0.0);
        }
        ((x1 - x0) as f32 / dt, (y1 - y0) as f32 / dt)
    }
}

/// Minimum release speed (logical px/s) required before velocity projection kicks in so gentle
/// free placement never drifts unintentionally.
const VELOCITY_FLICK_MIN_LOGICAL_PX_PER_SEC: f32 = 340.0;
/// Effective deceleration horizon (seconds) for flick-to-edge projection.
const VELOCITY_PROJECTION_HORIZON_SECS: f32 = 0.16;
/// Maximum single-axis projection travel (logical pixels) to keep flick gestures controllable.
const VELOCITY_PROJECTION_MAX_LOGICAL_PX: f32 = 360.0;

/// Projects `cur_rect` forward along `velocity_px_per_sec` to determine the resting drop zone of
/// a flick gesture. Returns `cur_rect` unchanged when release speed is below the flick threshold.
pub fn project_drag_rect(
    cur_rect: ScreenRect,
    velocity_px_per_sec: (f32, f32),
    scale: f32,
) -> ScreenRect {
    let (vx, vy) = velocity_px_per_sec;
    if !vx.is_finite() || !vy.is_finite() {
        return cur_rect;
    }
    let s = if scale.is_finite() {
        scale.max(0.5)
    } else {
        1.0
    };
    let speed = vx.hypot(vy);
    if speed < VELOCITY_FLICK_MIN_LOGICAL_PX_PER_SEC * s {
        return cur_rect;
    }
    let max_shift = VELOCITY_PROJECTION_MAX_LOGICAL_PX * s;
    let dx = (vx * VELOCITY_PROJECTION_HORIZON_SECS)
        .clamp(-max_shift, max_shift)
        .round() as i32;
    let dy = (vy * VELOCITY_PROJECTION_HORIZON_SECS)
        .clamp(-max_shift, max_shift)
        .round() as i32;
    ScreenRect {
        left: cur_rect.left + dx,
        top: cur_rect.top + dy,
        right: cur_rect.right + dx,
        bottom: cur_rect.bottom + dy,
    }
}

/// Axis-aligned physical screen rectangle (`left`, `top`, `right`, `bottom`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl ScreenRect {
    pub const fn from_tuple(r: (i32, i32, i32, i32)) -> Self {
        Self {
            left: r.0,
            top: r.1,
            right: r.2,
            bottom: r.3,
        }
    }

    pub const fn width(self) -> i32 {
        self.right - self.left
    }

    pub const fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub const fn center_x(self) -> i32 {
        self.left + self.width() / 2
    }

    pub const fn center_y(self) -> i32 {
        self.top + self.height() / 2
    }
}

/// Screen edge to which the mini-capsule can magnetically dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockEdge {
    Left,
    Right,
    Top,
}

impl DockEdge {
    /// Returns the resting idle logical `(width, height)` of the docked edge capsule:
    /// vertical edge strip (`16x56`) along left/right edges, horizontal strip (`56x16`) along top.
    pub const fn capsule_logical_size(self) -> (f32, f32) {
        match self {
            Self::Left | Self::Right => (CAPSULE_IDLE_WIDTH, CAPSULE_IDLE_HEIGHT),
            Self::Top => (CAPSULE_TOP_WIDTH, CAPSULE_TOP_HEIGHT),
        }
    }

    /// Returns the expanded (hover / captured) logical `(width, height)` of the docked capsule:
    /// vertical (`44x66`) along left/right edges, horizontal (`66x44`) along the top edge.
    pub const fn expanded_capsule_logical_size(self) -> (f32, f32) {
        match self {
            Self::Left | Self::Right => (CAPSULE_EXPANDED_WIDTH, CAPSULE_EXPANDED_HEIGHT),
            Self::Top => (CAPSULE_TOP_EXPANDED_WIDTH, CAPSULE_TOP_EXPANDED_HEIGHT),
        }
    }

    pub const fn is_horizontal(self) -> bool {
        matches!(self, Self::Top)
    }
}

/// Placement state of the mini-capsule across dock, expand, and drag cycles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapsulePlacement {
    /// Magnetically docked to `edge`, remembering its center along the edge axis
    /// (`center_y` for `Left`/`Right`; `center_x` for `Top`).
    Docked {
        edge: DockEdge,
        anchor_center: Option<i32>,
    },
    /// Freely positioned anywhere inside the monitor work area.
    Free { vis_x: i32, vis_y: i32 },
}

impl Default for CapsulePlacement {
    fn default() -> Self {
        Self::Docked {
            edge: DockEdge::Right,
            anchor_center: None,
        }
    }
}

impl CapsulePlacement {
    /// Logical `(width, height)` of the resting mini-capsule for this placement:
    /// `16x56` (left/right docked), `56x16` (top docked), or `44x66` (free-floating full pill).
    pub const fn capsule_logical_size(self) -> (f32, f32) {
        match self {
            Self::Docked { edge, .. } => edge.capsule_logical_size(),
            Self::Free { .. } => (CAPSULE_EXPANDED_WIDTH, CAPSULE_EXPANDED_HEIGHT),
        }
    }

    /// Logical `(width, height)` when hovered, capturing a new clip, or floating freely:
    /// `44x66` (left/right/free) or `66x44` (top docked).
    pub const fn expanded_logical_size(self) -> (f32, f32) {
        match self {
            Self::Docked { edge, .. } => edge.expanded_capsule_logical_size(),
            Self::Free { .. } => (CAPSULE_EXPANDED_WIDTH, CAPSULE_EXPANDED_HEIGHT),
        }
    }

    /// Logical `(width, height)` for the requested expanded/idle state.
    pub const fn logical_size_for_state(self, expanded: bool) -> (f32, f32) {
        if expanded {
            self.expanded_logical_size()
        } else {
            self.capsule_logical_size()
        }
    }

    /// Physical `(width, height)` rounded cleanly for the active display scale factor.
    pub fn capsule_physical_size(self, scale: f32) -> (i32, i32) {
        let (lw, lh) = self.capsule_logical_size();
        let s = scale.max(0.5);
        ((lw * s).round() as i32, (lh * s).round() as i32)
    }

    /// Physical `(width, height)` for the requested expanded/idle state.
    pub fn physical_size_for_state(self, expanded: bool, scale: f32) -> (i32, i32) {
        let (lw, lh) = self.logical_size_for_state(expanded);
        let s = scale.max(0.5);
        ((lw * s).round() as i32, (lh * s).round() as i32)
    }

    pub const fn is_horizontal(self) -> bool {
        match self {
            Self::Docked { edge, .. } => edge.is_horizontal(),
            Self::Free { .. } => false,
        }
    }
}

/// Computes exact edge-anchored physical `(vis_x, vis_y, phys_w, phys_h)` when transitioning
/// a docked capsule between its `Idle` edge strip (`16x56` / `56x16`) and its `Hover`/`Captured`
/// expanded glass pill (`44x66` / `66x44`) while preserving the docked edge and center axis.
pub fn compute_capsule_bounds_for_state(
    cur_rect: ScreenRect,
    work: ScreenRect,
    placement: CapsulePlacement,
    expanded: bool,
    edge_margin: i32,
    scale: f32,
) -> (i32, i32, i32, i32) {
    let margin = edge_margin.max(0);
    let (phys_w, phys_h) = placement.physical_size_for_state(expanded, scale);
    match placement {
        CapsulePlacement::Docked {
            edge: DockEdge::Right,
            anchor_center,
        } => {
            let min_x = work.left + margin;
            let vis_x = (work.right - phys_w - margin).max(min_x);
            let min_y = work.top + margin;
            let max_y = (work.bottom - phys_h - margin).max(min_y);
            let cy = anchor_center.unwrap_or(cur_rect.center_y());
            let vis_y = (cy - phys_h / 2).clamp(min_y, max_y);
            (vis_x, vis_y, phys_w, phys_h)
        }
        CapsulePlacement::Docked {
            edge: DockEdge::Left,
            anchor_center,
        } => {
            let vis_x = work.left + margin;
            let min_y = work.top + margin;
            let max_y = (work.bottom - phys_h - margin).max(min_y);
            let cy = anchor_center.unwrap_or(cur_rect.center_y());
            let vis_y = (cy - phys_h / 2).clamp(min_y, max_y);
            (vis_x, vis_y, phys_w, phys_h)
        }
        CapsulePlacement::Docked {
            edge: DockEdge::Top,
            anchor_center,
        } => {
            let min_x = work.left + margin;
            let max_x = (work.right - phys_w - margin).max(min_x);
            let cx = anchor_center.unwrap_or(cur_rect.center_x());
            let vis_x = (cx - phys_w / 2).clamp(min_x, max_x);
            let vis_y = work.top + margin;
            (vis_x, vis_y, phys_w, phys_h)
        }
        CapsulePlacement::Free { vis_x, vis_y } => {
            let safe_x = vis_x.clamp(work.left, (work.right - phys_w).max(work.left));
            let safe_y = vis_y.clamp(work.top, (work.bottom - phys_h).max(work.top));
            (safe_x, safe_y, phys_w, phys_h)
        }
    }
}

/// Settled physical target after releasing a mini-capsule drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapsuleSnapOutcome {
    pub vis_x: i32,
    pub vis_y: i32,
    pub phys_w: i32,
    pub phys_h: i32,
    pub placement: CapsulePlacement,
}

/// Computes the settled capsule placement & physical bounds after dragging the mini-capsule,
/// applying flick velocity projection (`velocity_px_per_sec`) when `snap_threshold > 0` so a
/// quick toss toward `Left`, `Right`, or `Top` docks magnetically even when released mid-flight.
///
/// Automatically orients the capsule horizontally (`58x38`) when docked along the top edge and
/// vertically (`38x58`) along left/right edges or when floating freely.
pub fn compute_capsule_snap_after_drag_with_velocity(
    cur_rect: ScreenRect,
    work: ScreenRect,
    edge_margin: i32,
    snap_threshold: i32,
    scale: f32,
    velocity_px_per_sec: (f32, f32),
) -> CapsuleSnapOutcome {
    let margin = edge_margin.max(0);
    let threshold = snap_threshold.max(0);
    let projected = if threshold > 0 {
        project_drag_rect(cur_rect, velocity_px_per_sec, scale)
    } else {
        cur_rect
    };

    let (vert_w, vert_h) = CapsulePlacement::Docked {
        edge: DockEdge::Right,
        anchor_center: None,
    }
    .capsule_physical_size(scale);
    let (horiz_w, horiz_h) = CapsulePlacement::Docked {
        edge: DockEdge::Top,
        anchor_center: None,
    }
    .capsule_physical_size(scale);
    let (free_w, free_h) =
        CapsulePlacement::Free { vis_x: 0, vis_y: 0 }.capsule_physical_size(scale);

    // Measure distances from the projected rect's edges to the monitor's 3 dock edges.
    let dist_left = (projected.left - (work.left + margin)).max(0);
    let dist_right = ((work.right - margin) - projected.right).max(0);
    let dist_top = (projected.top - (work.top + margin)).max(0);

    let detected_edge = if threshold > 0 {
        let mut best: Option<(DockEdge, i32)> = None;
        for (edge, dist) in [
            (DockEdge::Top, dist_top),
            (DockEdge::Right, dist_right),
            (DockEdge::Left, dist_left),
        ] {
            if dist <= threshold && best.is_none_or(|(_, best_d)| dist < best_d) {
                best = Some((edge, dist));
            }
        }
        best.map(|(edge, _)| edge)
    } else {
        // Auto-snap disabled: still recognize an already flush-docked edge within 3px tolerance.
        const FLUSH_TOLERANCE: i32 = 3;
        if dist_top <= FLUSH_TOLERANCE && dist_top <= dist_left && dist_top <= dist_right {
            Some(DockEdge::Top)
        } else if dist_right <= FLUSH_TOLERANCE && dist_right <= dist_left {
            Some(DockEdge::Right)
        } else if dist_left <= FLUSH_TOLERANCE {
            Some(DockEdge::Left)
        } else {
            None
        }
    };

    match detected_edge {
        Some(DockEdge::Top) => {
            let cx = projected.center_x();
            let min_x = work.left + margin;
            let max_x = (work.right - horiz_w - margin).max(min_x);
            let vis_x = (cx - horiz_w / 2).clamp(min_x, max_x);
            let vis_y = work.top + margin;
            CapsuleSnapOutcome {
                vis_x,
                vis_y,
                phys_w: horiz_w,
                phys_h: horiz_h,
                placement: CapsulePlacement::Docked {
                    edge: DockEdge::Top,
                    anchor_center: Some(vis_x + horiz_w / 2),
                },
            }
        }
        Some(edge @ (DockEdge::Left | DockEdge::Right)) => {
            let cy = projected.center_y();
            let min_x = work.left + margin;
            let max_x = (work.right - vert_w - margin).max(min_x);
            let min_y = work.top + margin;
            let max_y = (work.bottom - vert_h - margin).max(min_y);
            let vis_x = if edge == DockEdge::Right {
                max_x
            } else {
                min_x
            };
            let clamped_y = (cy - vert_h / 2).clamp(min_y, max_y);
            // Gently snap near bottom corner when auto-snap is enabled so the pill sits cleanly.
            let vis_y = if threshold > 0 && (max_y - clamped_y).abs() <= threshold {
                max_y
            } else {
                clamped_y
            };
            CapsuleSnapOutcome {
                vis_x,
                vis_y,
                phys_w: vert_w,
                phys_h: vert_h,
                placement: CapsulePlacement::Docked {
                    edge,
                    anchor_center: Some(vis_y + vert_h / 2),
                },
            }
        }
        None => {
            // Free placement uses actual release rect and preserves full `44x66` floating pill.
            let cx = cur_rect.center_x();
            let cy = cur_rect.center_y();
            let safe_x = (cx - free_w / 2).clamp(work.left, (work.right - free_w).max(work.left));
            let safe_y = (cy - free_h / 2).clamp(work.top, (work.bottom - free_h).max(work.top));
            CapsuleSnapOutcome {
                vis_x: safe_x,
                vis_y: safe_y,
                phys_w: free_w,
                phys_h: free_h,
                placement: CapsulePlacement::Free {
                    vis_x: safe_x,
                    vis_y: safe_y,
                },
            }
        }
    }
}

/// Updates capsule docking preference after the user finishes dragging the full floating panel.
///
/// When docked, smoothly tracks the closest screen edge among `Top` (when pulled near the top
/// border), `Left`, and `Right` so subsequent blur-to-capsule collapses feel completely natural.
pub fn update_placement_after_panel_drag(
    panel_rect: ScreenRect,
    work: Option<ScreenRect>,
    prev_placement: CapsulePlacement,
    prev_free_offset: Option<(i32, i32)>,
    scale: f32,
    snap_threshold: i32,
) -> (CapsulePlacement, Option<(i32, i32)>) {
    match prev_placement {
        CapsulePlacement::Docked {
            edge: prev_edge, ..
        } => {
            let next_edge = if let Some(w) = work {
                let dist_left = (panel_rect.left - w.left).max(0);
                let dist_right = (w.right - panel_rect.right).max(0);
                let dist_top = (panel_rect.top - w.top).max(0);
                let top_zone = snap_threshold.max(36);
                if dist_top <= top_zone && dist_top <= dist_left && dist_top <= dist_right {
                    DockEdge::Top
                } else if panel_rect.center_x() >= w.center_x() {
                    DockEdge::Right
                } else {
                    DockEdge::Left
                }
            } else {
                prev_edge
            };
            let anchor_center = match next_edge {
                DockEdge::Top => Some(panel_rect.center_x()),
                DockEdge::Left | DockEdge::Right => Some(panel_rect.center_y()),
            };
            (
                CapsulePlacement::Docked {
                    edge: next_edge,
                    anchor_center,
                },
                None,
            )
        }
        CapsulePlacement::Free { .. } => {
            let (cap_w, cap_h) = prev_placement.capsule_physical_size(scale);
            let pw = panel_rect.width().max(1);
            let ph = panel_rect.height().max(1);
            let (ox, oy) = prev_free_offset.unwrap_or(((pw - cap_w) / 2, (ph - cap_h) / 2));
            let clamped_ox = ox.clamp(0, (pw - cap_w).max(0));
            let clamped_oy = oy.clamp(0, (ph - cap_h).max(0));
            (
                CapsulePlacement::Free {
                    vis_x: panel_rect.left + clamped_ox,
                    vis_y: panel_rect.top + clamped_oy,
                },
                Some((clamped_ox, clamped_oy)),
            )
        }
    }
}

/// Computes target physical panel origin `(px_x, px_y)` and updated free offset when expanding
/// from the mini-capsule (`cap_rect`) so the initial morph frame matches the exact physical
/// capsule coordinates with zero jump across `Left`, `Right`, `Top`, and `Free` placements.
pub fn compute_panel_bounds_from_capsule(
    cap_rect: ScreenRect,
    work: ScreenRect,
    placement: CapsulePlacement,
    saved_free_offset: Option<(i32, i32)>,
    phys_panel_w: i32,
    phys_panel_h: i32,
    phys_panel_margin: i32,
) -> (i32, i32, Option<(i32, i32)>) {
    let margin = phys_panel_margin.max(0);
    let min_x = work.left + margin;
    let max_x = (work.right - phys_panel_w - margin).max(min_x);
    let min_y = work.top + margin;
    let max_y = (work.bottom - phys_panel_h - margin).max(min_y);

    match placement {
        CapsulePlacement::Docked {
            edge: DockEdge::Right,
            anchor_center,
        } => {
            let cy = anchor_center.unwrap_or(cap_rect.center_y());
            let px_y = (cy - phys_panel_h / 2).clamp(min_y, max_y);
            (max_x, px_y, None)
        }
        CapsulePlacement::Docked {
            edge: DockEdge::Left,
            anchor_center,
        } => {
            let cy = anchor_center.unwrap_or(cap_rect.center_y());
            let px_y = (cy - phys_panel_h / 2).clamp(min_y, max_y);
            (min_x, px_y, None)
        }
        CapsulePlacement::Docked {
            edge: DockEdge::Top,
            anchor_center,
        } => {
            let cx = anchor_center.unwrap_or(cap_rect.center_x());
            let px_x = (cx - phys_panel_w / 2).clamp(min_x, max_x);
            (px_x, min_y, None)
        }
        CapsulePlacement::Free { .. } => {
            let (raw_x, raw_y) = if let Some((ox, oy)) = saved_free_offset {
                (cap_rect.left - ox, cap_rect.top - oy)
            } else {
                (
                    cap_rect.center_x() - phys_panel_w / 2,
                    cap_rect.center_y() - phys_panel_h / 2,
                )
            };
            let mut px_x = raw_x.clamp(min_x, max_x);
            let mut px_y = raw_y.clamp(min_y, max_y);

            let contain_min_x = cap_rect.right - phys_panel_w;
            let contain_max_x = cap_rect.left;
            if contain_min_x <= contain_max_x {
                px_x = px_x.clamp(contain_min_x, contain_max_x);
            }
            let contain_min_y = cap_rect.bottom - phys_panel_h;
            let contain_max_y = cap_rect.top;
            if contain_min_y <= contain_max_y {
                px_y = px_y.clamp(contain_min_y, contain_max_y);
            }

            px_x = px_x.clamp(work.left, (work.right - phys_panel_w).max(work.left));
            px_y = px_y.clamp(work.top, (work.bottom - phys_panel_h).max(work.top));
            (
                px_x,
                px_y,
                Some((cap_rect.left - px_x, cap_rect.top - px_y)),
            )
        }
    }
}

/// Complete collapse trajectory from a full floating panel into the mini-capsule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CapsuleCollapsePlan {
    pub cap_x: i32,
    pub cap_y: i32,
    pub cap_logical_w: f32,
    pub cap_logical_h: f32,
    pub to_local_x: f32,
    pub to_local_y: f32,
    pub glide_window: Option<((i32, i32), (i32, i32))>,
    pub updated_placement: CapsulePlacement,
}

/// Computes the exact collapse trajectory from `panel_rect` into the mini-capsule across
/// `Left`, `Right`, `Top`, and `Free` placements: collapses purely in-place whenever the target
/// capsule lies inside the panel bounds, or glides the OS window smoothly when folding a distant
/// mid-screen panel into an edge-docked capsule so the transition finishes with `0.0px` jump.
pub fn compute_capsule_collapse_plan(
    panel_rect: ScreenRect,
    work: ScreenRect,
    placement: CapsulePlacement,
    phys_cap_margin: i32,
    phys_overhang_allowance: i32,
    scale: f32,
) -> CapsuleCollapsePlan {
    let (cap_logical_w, cap_logical_h) = placement.capsule_logical_size();
    let (phys_cap_w, phys_cap_h) = placement.capsule_physical_size(scale);
    let pw = panel_rect.width().max(phys_cap_w);
    let ph = panel_rect.height().max(phys_cap_h);
    let margin = phys_cap_margin.max(0);

    let (cap_x, cap_y, updated_placement) = match placement {
        CapsulePlacement::Docked {
            edge: edge @ (DockEdge::Left | DockEdge::Right),
            anchor_center,
        } => {
            let min_x = work.left + margin;
            let max_x = (work.right - phys_cap_w - margin).max(min_x);
            let min_y = work.top + margin;
            let max_y = (work.bottom - phys_cap_h - margin).max(min_y);
            let cx = if edge == DockEdge::Right {
                max_x
            } else {
                min_x
            };
            let cy_mid = anchor_center.unwrap_or(work.center_y());
            let cy = (cy_mid - phys_cap_h / 2).clamp(min_y, max_y);
            (
                cx,
                cy,
                CapsulePlacement::Docked {
                    edge,
                    anchor_center: Some(cy + phys_cap_h / 2),
                },
            )
        }
        CapsulePlacement::Docked {
            edge: DockEdge::Top,
            anchor_center,
        } => {
            let min_x = work.left + margin;
            let max_x = (work.right - phys_cap_w - margin).max(min_x);
            let cx_mid = anchor_center.unwrap_or(work.center_x());
            let cx = (cx_mid - phys_cap_w / 2).clamp(min_x, max_x);
            let cy = work.top + margin;
            (
                cx,
                cy,
                CapsulePlacement::Docked {
                    edge: DockEdge::Top,
                    anchor_center: Some(cx + phys_cap_w / 2),
                },
            )
        }
        CapsulePlacement::Free { vis_x, vis_y } => {
            let cx = vis_x.clamp(work.left, (work.right - phys_cap_w).max(work.left));
            let cy = vis_y.clamp(work.top, (work.bottom - phys_cap_h).max(work.top));
            (
                cx,
                cy,
                CapsulePlacement::Free {
                    vis_x: cx,
                    vis_y: cy,
                },
            )
        }
    };

    let allow = phys_overhang_allowance.max(0);
    let inside_x =
        cap_x >= panel_rect.left - allow && cap_x + phys_cap_w <= panel_rect.right + allow;
    let inside_y =
        cap_y >= panel_rect.top - allow && cap_y + phys_cap_h <= panel_rect.bottom + allow;
    let inv_scale = 1.0 / scale.max(0.5);

    if inside_x && inside_y {
        CapsuleCollapsePlan {
            cap_x,
            cap_y,
            cap_logical_w,
            cap_logical_h,
            to_local_x: (cap_x - panel_rect.left) as f32 * inv_scale,
            to_local_y: (cap_y - panel_rect.top) as f32 * inv_scale,
            glide_window: None,
            updated_placement,
        }
    } else {
        let local_px_x = (cap_x - panel_rect.left).clamp(0, (pw - phys_cap_w).max(0));
        let local_px_y = (cap_y - panel_rect.top).clamp(0, (ph - phys_cap_h).max(0));
        let end_win_x = cap_x - local_px_x;
        let end_win_y = cap_y - local_px_y;
        CapsuleCollapsePlan {
            cap_x,
            cap_y,
            cap_logical_w,
            cap_logical_h,
            to_local_x: local_px_x as f32 * inv_scale,
            to_local_y: local_px_y as f32 * inv_scale,
            glide_window: Some(((panel_rect.left, panel_rect.top), (end_win_x, end_win_y))),
            updated_placement,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK_1080P: ScreenRect = ScreenRect {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };

    #[test]
    fn capsule_snap_supports_top_left_right_and_free_orientation_switching() {
        // 1. Drag near top edge -> snaps horizontally (56x16 idle strip) to Top edge centered on drop x.
        let near_top = ScreenRect {
            left: 920,
            top: 22,
            right: 964,
            bottom: 88,
        };
        let top_res = compute_capsule_snap_after_drag_with_velocity(
            near_top,
            WORK_1080P,
            10,
            42,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!((top_res.phys_w, top_res.phys_h), (56, 16));
        assert_eq!(top_res.vis_y, 10);
        assert!(matches!(
            top_res.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Top,
                ..
            }
        ));

        // 2. Drag horizontal top capsule back into middle -> restores full 44x66 free floating pill.
        let middle = ScreenRect {
            left: 880,
            top: 400,
            right: 936,
            bottom: 416,
        };
        let free_res = compute_capsule_snap_after_drag_with_velocity(
            middle,
            WORK_1080P,
            10,
            42,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!((free_res.phys_w, free_res.phys_h), (44, 66));
        assert!(matches!(free_res.placement, CapsulePlacement::Free { .. }));

        // 3. Drag near left edge -> snaps vertically (16x56 idle strip) to Left edge.
        let near_left = ScreenRect {
            left: 24,
            top: 300,
            right: 68,
            bottom: 366,
        };
        let left_res = compute_capsule_snap_after_drag_with_velocity(
            near_left,
            WORK_1080P,
            10,
            42,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!((left_res.phys_w, left_res.phys_h), (16, 56));
        assert_eq!(left_res.vis_x, 10);
        assert!(matches!(
            left_res.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Left,
                ..
            }
        ));

        // 4. Drag near right edge -> snaps vertically (16x56 idle strip) to Right edge.
        let near_right = ScreenRect {
            left: 1860,
            top: 300,
            right: 1904,
            bottom: 366,
        };
        let right_res = compute_capsule_snap_after_drag_with_velocity(
            near_right,
            WORK_1080P,
            10,
            42,
            1.0,
            (0.0, 0.0),
        );
        assert_eq!((right_res.phys_w, right_res.phys_h), (16, 56));
        assert_eq!(right_res.vis_x, 1920 - 16 - 10);
        assert!(matches!(
            right_res.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Right,
                ..
            }
        ));
    }

    #[test]
    fn top_docked_capsule_expands_downward_and_collapses_back_in_place() {
        let cap_rect = ScreenRect {
            left: 932,
            top: 10,
            right: 988,
            bottom: 26,
        };
        let placement = CapsulePlacement::Docked {
            edge: DockEdge::Top,
            anchor_center: Some(960),
        };
        let (px_x, px_y, offset) =
            compute_panel_bounds_from_capsule(cap_rect, WORK_1080P, placement, None, 716, 460, 12);
        assert_eq!((px_x, px_y), (602, 12));
        assert!(offset.is_none());

        let panel_rect = ScreenRect {
            left: px_x,
            top: px_y,
            right: px_x + 716,
            bottom: px_y + 460,
        };
        let plan = compute_capsule_collapse_plan(panel_rect, WORK_1080P, placement, 10, 16, 1.0);
        assert_eq!((plan.cap_x, plan.cap_y), (932, 10));
        assert_eq!((plan.cap_logical_w, plan.cap_logical_h), (56.0, 16.0));
        assert!(plan.glide_window.is_none());
        assert_eq!(plan.to_local_x, (932 - 602) as f32);
        assert_eq!(plan.to_local_y, (10 - 12) as f32);
    }

    #[test]
    fn capsule_bounds_for_state_anchors_docked_edge_and_preserves_center() {
        let idle_right = ScreenRect {
            left: 1904,
            top: 492,
            right: 1920,
            bottom: 548,
        };
        let right_placement = CapsulePlacement::Docked {
            edge: DockEdge::Right,
            anchor_center: Some(520),
        };
        let (ex, ey, ew, eh) =
            compute_capsule_bounds_for_state(idle_right, WORK_1080P, right_placement, true, 0, 1.0);
        assert_eq!((ew, eh), (44, 66));
        assert_eq!(ex + ew, 1920);
        assert_eq!(ey + eh / 2, 520);

        let top_placement = CapsulePlacement::Docked {
            edge: DockEdge::Top,
            anchor_center: Some(960),
        };
        let idle_top = ScreenRect {
            left: 932,
            top: 0,
            right: 988,
            bottom: 16,
        };
        let (tx, ty, tw, th) =
            compute_capsule_bounds_for_state(idle_top, WORK_1080P, top_placement, true, 0, 1.0);
        assert_eq!((tw, th), (66, 44));
        assert_eq!(ty, 0);
        assert_eq!(tx + tw / 2, 960);
    }

    #[test]
    fn panel_drag_near_top_switches_dock_edge_to_top() {
        let near_top_panel = ScreenRect {
            left: 600,
            top: 14,
            right: 1280,
            bottom: 434,
        };
        let (next, free_off) = update_placement_after_panel_drag(
            near_top_panel,
            Some(WORK_1080P),
            CapsulePlacement::default(),
            None,
            1.0,
            42,
        );
        assert!(free_off.is_none());
        assert_eq!(
            next,
            CapsulePlacement::Docked {
                edge: DockEdge::Top,
                anchor_center: Some(940),
            }
        );
    }

    #[test]
    fn snap_to_physical_px_aligns_fractional_hidpi_coordinates() {
        // 125% (1.25x): 10.3 * 1.25 = 12.875 -> rounds to 13 physical px -> 10.4 logical px.
        let s125 = snap_to_physical_px(10.3, 1.25);
        assert!((s125 * 1.25 - 13.0).abs() < 1e-4);

        // 150% (1.5x): 10.1 * 1.5 = 15.15 -> rounds to 15 physical px -> 10.0 logical px.
        let s150 = snap_to_physical_px(10.1, 1.5);
        assert!((s150 * 1.5 - 15.0).abs() < 1e-4);

        // 200% (2.0x): 10.26 * 2.0 = 20.52 -> rounds to 21 physical px -> 10.5 logical px.
        let s200 = snap_to_physical_px(10.26, 2.0);
        assert!((s200 - 10.5).abs() < 1e-4);

        assert_eq!(snap_to_physical_px(f32::NAN, 1.5), 0.0);
    }

    #[test]
    fn velocity_projection_flicks_capsule_to_left_right_and_top_edges() {
        // 1. Released 180px away from left edge, flicked leftward -> magnetically snaps Left.
        let left_mid = ScreenRect {
            left: 180,
            top: 400,
            right: 224,
            bottom: 466,
        };
        let left_snap = compute_capsule_snap_after_drag_with_velocity(
            left_mid,
            WORK_1080P,
            10,
            42,
            1.0,
            (-1200.0, 0.0),
        );
        assert!(matches!(
            left_snap.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Left,
                ..
            }
        ));
        assert_eq!(left_snap.vis_x, 10);

        // 2. Released 180px from right edge, flicked rightward -> magnetically snaps Right.
        let right_mid = ScreenRect {
            left: 1700,
            top: 400,
            right: 1744,
            bottom: 466,
        };
        let right_snap = compute_capsule_snap_after_drag_with_velocity(
            right_mid,
            WORK_1080P,
            10,
            42,
            1.0,
            (1300.0, 0.0),
        );
        assert!(matches!(
            right_snap.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Right,
                ..
            }
        ));
        assert_eq!(right_snap.vis_x, 1920 - 16 - 10);

        // 3. Released 160px below top edge, flicked upward -> magnetically snaps horizontally Top.
        let top_mid = ScreenRect {
            left: 900,
            top: 160,
            right: 944,
            bottom: 226,
        };
        let top_snap = compute_capsule_snap_after_drag_with_velocity(
            top_mid,
            WORK_1080P,
            10,
            42,
            1.0,
            (0.0, -1100.0),
        );
        assert!(matches!(
            top_snap.placement,
            CapsulePlacement::Docked {
                edge: DockEdge::Top,
                ..
            }
        ));
        assert_eq!((top_snap.phys_w, top_snap.phys_h), (56, 16));

        // 4. Slow deliberate placement in middle -> stays Free at exact drop coordinates.
        let slow_free = compute_capsule_snap_after_drag_with_velocity(
            left_mid,
            WORK_1080P,
            10,
            42,
            1.0,
            (-120.0, 40.0),
        );
        assert_eq!(
            slow_free.placement,
            CapsulePlacement::Free {
                vis_x: 180,
                vis_y: 400
            }
        );
    }

    #[test]
    fn drag_velocity_tracker_computes_recent_speed_and_clears_after_pause() {
        let mut tracker = DragVelocityTracker::new();
        let t0 = Instant::now();
        tracker.record((500, 300), t0);
        tracker.record((460, 300), t0 + Duration::from_millis(20));
        tracker.record((400, 300), t0 + Duration::from_millis(40));

        let (vx, vy) = tracker.velocity_px_per_sec(t0 + Duration::from_millis(45));
        assert!(
            vx < -2000.0 && vx > -3000.0,
            "expected ~-2500 px/s, got {vx}"
        );
        assert!(vy.abs() < 1.0);

        // Pausing for > 110ms before release zeroes release velocity cleanly.
        assert_eq!(
            tracker.velocity_px_per_sec(t0 + Duration::from_millis(200)),
            (0.0, 0.0)
        );
    }
}
