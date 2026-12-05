//! Pure-Rust heterogeneous multi-display geometry engine for macOS `NSScreen` topology.
//!
//! Stitches displays with independent `backingScaleFactor` values (e.g. 2x Retina + 1x external)
//! into a unified physical pixel coordinate space without overlap or scale drift.

use std::collections::VecDeque;

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::MonitorWorkArea;

/// Sanitizes a per-display macOS `backingScaleFactor`, clamping invalid values to `1.0`.
pub fn sanitize_backing_scale(raw_scale: f64) -> f64 {
    if raw_scale.is_finite() && (0.5..=8.0).contains(&raw_scale) {
        raw_scale
    } else {
        1.0
    }
}

/// Converts a Cocoa bottom-left-origin rect `(x, y, w, h)` into a top-left logical rectangle.
pub fn cocoa_rect_to_top_left(
    primary_h: f64,
    origin_x: f64,
    origin_y: f64,
    width: f64,
    height: f64,
) -> PhysicalRect {
    let left = origin_x.round() as i32;
    let top = (primary_h - (origin_y + height)).round() as i32;
    let right = (origin_x + width).round() as i32;
    let bottom = (primary_h - origin_y).round() as i32;
    PhysicalRect::new(left, top, (right - left).max(1), (bottom - top).max(1))
}

const fn rect_right(r: PhysicalRect) -> i32 {
    r.x.saturating_add(r.width)
}

const fn rect_bottom(r: PhysicalRect) -> i32 {
    r.y.saturating_add(r.height)
}

const fn point_in_rect(rect: PhysicalRect, px: i32, py: i32) -> bool {
    px >= rect.x && px < rect_right(rect) && py >= rect.y && py < rect_bottom(rect)
}

/// Returns `true` when `window` covers `display` within `tolerance` units on all four sides.
pub const fn rect_covers_display(
    window: PhysicalRect,
    display: PhysicalRect,
    tolerance: i32,
) -> bool {
    if display.width <= 0 || display.height <= 0 || window.width <= 0 || window.height <= 0 {
        return false;
    }
    let tol = if tolerance < 0 { 0 } else { tolerance };
    window.x <= display.x.saturating_add(tol)
        && window.y <= display.y.saturating_add(tol)
        && rect_right(window) >= rect_right(display).saturating_sub(tol)
        && rect_bottom(window) >= rect_bottom(display).saturating_sub(tol)
}

/// Per-display logical bounds paired with its own Retina `backingScaleFactor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CocoaScreenMetrics {
    pub frame_pts: PhysicalRect,
    pub visible_frame_pts: PhysicalRect,
    pub backing_scale: f64,
    pub is_primary: bool,
}

impl CocoaScreenMetrics {
    pub fn from_cocoa_frames(
        primary_h: f64,
        frame: (f64, f64, f64, f64),
        visible_frame: (f64, f64, f64, f64),
        backing_scale: f64,
        is_primary: bool,
    ) -> Self {
        Self {
            frame_pts: cocoa_rect_to_top_left(primary_h, frame.0, frame.1, frame.2, frame.3),
            visible_frame_pts: cocoa_rect_to_top_left(
                primary_h,
                visible_frame.0,
                visible_frame.1,
                visible_frame.2,
                visible_frame.3,
            ),
            backing_scale: sanitize_backing_scale(backing_scale),
            is_primary,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct MappedScreen {
    frame_pts: PhysicalRect,
    scale: f64,
    is_primary: bool,
    frame_phys: PhysicalRect,
    visible_phys: PhysicalRect,
}

impl MappedScreen {
    fn map_point_pts_to_phys(&self, pt_x: f64, pt_y: f64) -> PhysicalPoint {
        let px =
            self.frame_phys.x + ((pt_x - f64::from(self.frame_pts.x)) * self.scale).round() as i32;
        let py =
            self.frame_phys.y + ((pt_y - f64::from(self.frame_pts.y)) * self.scale).round() as i32;
        PhysicalPoint { x: px, y: py }
    }
}

const fn intervals_overlap_or_touch(a0: i32, a1: i32, b0: i32, b1: i32) -> bool {
    a0 <= b1 && b0 <= a1
}

fn rect_distance_sq(a: PhysicalRect, b: PhysicalRect) -> i64 {
    let ar = rect_right(a);
    let ab = rect_bottom(a);
    let br = rect_right(b);
    let bb = rect_bottom(b);
    let dx = if ar < b.x {
        i64::from(b.x - ar)
    } else if br < a.x {
        i64::from(a.x - br)
    } else {
        0
    };
    let dy = if ab < b.y {
        i64::from(b.y - ab)
    } else if bb < a.y {
        i64::from(a.y - bb)
    } else {
        0
    };
    dx * dx + dy * dy
}

fn place_screen(
    src: &CocoaScreenMetrics,
    scale: f64,
    origin_x: i32,
    origin_y: i32,
) -> MappedScreen {
    let phys_w = (f64::from(src.frame_pts.width.max(1)) * scale)
        .round()
        .max(1.0) as i32;
    let phys_h = (f64::from(src.frame_pts.height.max(1)) * scale)
        .round()
        .max(1.0) as i32;
    let vl =
        origin_x + (f64::from(src.visible_frame_pts.x - src.frame_pts.x) * scale).round() as i32;
    let vt =
        origin_y + (f64::from(src.visible_frame_pts.y - src.frame_pts.y) * scale).round() as i32;
    let vw = (f64::from(src.visible_frame_pts.width.max(1)) * scale)
        .round()
        .max(1.0) as i32;
    let vh = (f64::from(src.visible_frame_pts.height.max(1)) * scale)
        .round()
        .max(1.0) as i32;
    MappedScreen {
        frame_pts: src.frame_pts,
        scale,
        is_primary: src.is_primary,
        frame_phys: PhysicalRect::new(origin_x, origin_y, phys_w, phys_h),
        visible_phys: PhysicalRect::new(vl, vt, vw, vh),
    }
}

/// Stitched heterogeneous display space for macOS multi-monitor work area queries.
#[derive(Debug, Clone, Default)]
pub struct CocoaMultiDisplaySpace {
    screens: Vec<MappedScreen>,
}

impl CocoaMultiDisplaySpace {
    pub fn new(raw_screens: &[CocoaScreenMetrics]) -> Self {
        if raw_screens.is_empty() {
            return Self {
                screens: Vec::new(),
            };
        }
        let primary_idx = raw_screens
            .iter()
            .position(|s| s.is_primary || point_in_rect(s.frame_pts, 0, 0))
            .unwrap_or(0);
        let mut placed: Vec<Option<MappedScreen>> = vec![None; raw_screens.len()];
        let primary = &raw_screens[primary_idx];
        let p_scale = sanitize_backing_scale(primary.backing_scale);
        let pox = (f64::from(primary.frame_pts.x) * p_scale).round() as i32;
        let poy = (f64::from(primary.frame_pts.y) * p_scale).round() as i32;
        placed[primary_idx] = Some(place_screen(primary, p_scale, pox, poy));

        let mut queue = VecDeque::new();
        queue.push_back(primary_idx);

        while let Some(anchor_idx) = queue.pop_front() {
            let Some(anchor) = placed[anchor_idx] else {
                continue;
            };
            for (idx, cand) in raw_screens.iter().enumerate() {
                if placed[idx].is_some() {
                    continue;
                }
                let scale = sanitize_backing_scale(cand.backing_scale);
                let cw = (f64::from(cand.frame_pts.width.max(1)) * scale)
                    .round()
                    .max(1.0) as i32;
                let ch = (f64::from(cand.frame_pts.height.max(1)) * scale)
                    .round()
                    .max(1.0) as i32;
                let ar = rect_right(anchor.frame_pts);
                let ab = rect_bottom(anchor.frame_pts);
                let cr = rect_right(cand.frame_pts);
                let cb = rect_bottom(cand.frame_pts);

                let origin = if cand.frame_pts.x.abs_diff(ar) <= 1
                    && intervals_overlap_or_touch(cand.frame_pts.y, cb, anchor.frame_pts.y, ab)
                {
                    let py = anchor.frame_phys.y
                        + (f64::from(cand.frame_pts.y - anchor.frame_pts.y) * anchor.scale).round()
                            as i32;
                    Some((rect_right(anchor.frame_phys), py))
                } else if cr.abs_diff(anchor.frame_pts.x) <= 1
                    && intervals_overlap_or_touch(cand.frame_pts.y, cb, anchor.frame_pts.y, ab)
                {
                    let py = anchor.frame_phys.y
                        + (f64::from(cand.frame_pts.y - anchor.frame_pts.y) * anchor.scale).round()
                            as i32;
                    Some((anchor.frame_phys.x - cw, py))
                } else if cand.frame_pts.y.abs_diff(ab) <= 1
                    && intervals_overlap_or_touch(cand.frame_pts.x, cr, anchor.frame_pts.x, ar)
                {
                    let px = anchor.frame_phys.x
                        + (f64::from(cand.frame_pts.x - anchor.frame_pts.x) * anchor.scale).round()
                            as i32;
                    Some((px, rect_bottom(anchor.frame_phys)))
                } else if cb.abs_diff(anchor.frame_pts.y) <= 1
                    && intervals_overlap_or_touch(cand.frame_pts.x, cr, anchor.frame_pts.x, ar)
                {
                    let px = anchor.frame_phys.x
                        + (f64::from(cand.frame_pts.x - anchor.frame_pts.x) * anchor.scale).round()
                            as i32;
                    Some((px, anchor.frame_phys.y - ch))
                } else {
                    None
                };

                if let Some((ox, oy)) = origin {
                    placed[idx] = Some(place_screen(cand, scale, ox, oy));
                    queue.push_back(idx);
                }
            }
        }

        for (idx, cand) in raw_screens.iter().enumerate() {
            if placed[idx].is_some() {
                continue;
            }
            let scale = sanitize_backing_scale(cand.backing_scale);
            let nearest = placed
                .iter()
                .flatten()
                .min_by_key(|a| rect_distance_sq(cand.frame_pts, a.frame_pts))
                .copied();
            let (ox, oy) = if let Some(anchor) = nearest {
                let px = anchor.frame_phys.x
                    + (f64::from(cand.frame_pts.x - anchor.frame_pts.x) * anchor.scale).round()
                        as i32;
                let py = anchor.frame_phys.y
                    + (f64::from(cand.frame_pts.y - anchor.frame_pts.y) * anchor.scale).round()
                        as i32;
                (px, py)
            } else {
                (
                    (f64::from(cand.frame_pts.x) * scale).round() as i32,
                    (f64::from(cand.frame_pts.y) * scale).round() as i32,
                )
            };
            placed[idx] = Some(place_screen(cand, scale, ox, oy));
        }

        Self {
            screens: placed.into_iter().flatten().collect(),
        }
    }

    pub fn all_monitor_work_areas(&self) -> Vec<MonitorWorkArea> {
        self.screens
            .iter()
            .map(|s| MonitorWorkArea {
                rect: s.visible_phys,
                scale_factor: s.scale as f32,
                is_primary: s.is_primary,
            })
            .collect()
    }

    pub fn all_frames_pts(&self) -> Vec<PhysicalRect> {
        self.screens.iter().map(|s| s.frame_pts).collect()
    }

    fn screen_for_point_pts(&self, pt_x: f64, pt_y: f64) -> Option<&MappedScreen> {
        let rx = pt_x.round() as i32;
        let ry = pt_y.round() as i32;
        if let Some(hit) = self
            .screens
            .iter()
            .find(|s| point_in_rect(s.frame_pts, rx, ry))
        {
            return Some(hit);
        }
        self.screens.iter().min_by_key(|s| {
            let r = rect_right(s.frame_pts);
            let b = rect_bottom(s.frame_pts);
            let cx = rx.clamp(s.frame_pts.x, r.max(s.frame_pts.x));
            let cy = ry.clamp(s.frame_pts.y, b.max(s.frame_pts.y));
            i64::from((rx - cx).abs()) + i64::from((ry - cy).abs())
        })
    }

    fn screen_for_point_phys(&self, phys_x: i32, phys_y: i32) -> Option<&MappedScreen> {
        if let Some(hit) = self
            .screens
            .iter()
            .find(|s| point_in_rect(s.frame_phys, phys_x, phys_y))
        {
            return Some(hit);
        }
        self.screens.iter().min_by_key(|s| {
            let r = rect_right(s.frame_phys);
            let b = rect_bottom(s.frame_phys);
            let cx = phys_x.clamp(s.frame_phys.x, r.max(s.frame_phys.x));
            let cy = phys_y.clamp(s.frame_phys.y, b.max(s.frame_phys.y));
            i64::from((phys_x - cx).abs()) + i64::from((phys_y - cy).abs())
        })
    }

    pub fn point_pts_to_phys(&self, pt_x: f64, pt_y: f64) -> Option<PhysicalPoint> {
        let scr = self.screen_for_point_pts(pt_x, pt_y)?;
        Some(scr.map_point_pts_to_phys(pt_x, pt_y))
    }

    pub fn rect_pts_to_phys(&self, rect_pts: PhysicalRect) -> Option<PhysicalRect> {
        let cx = f64::from(rect_pts.x) + f64::from(rect_pts.width) * 0.5;
        let cy = f64::from(rect_pts.y) + f64::from(rect_pts.height) * 0.5;
        let scr = self.screen_for_point_pts(cx, cy)?;
        let origin = scr.map_point_pts_to_phys(f64::from(rect_pts.x), f64::from(rect_pts.y));
        let pw = (f64::from(rect_pts.width.max(1)) * scr.scale)
            .round()
            .max(1.0) as i32;
        let ph = (f64::from(rect_pts.height.max(1)) * scr.scale)
            .round()
            .max(1.0) as i32;
        Some(PhysicalRect::new(origin.x, origin.y, pw, ph))
    }

    pub fn work_area_at_phys(&self, phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
        self.screen_for_point_phys(phys_x, phys_y)
            .map(|s| s.visible_phys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_retina_and_1x_monitors_expose_accurate_work_areas_and_scale() {
        let primary_h = 900.0;
        let screens = [
            CocoaScreenMetrics::from_cocoa_frames(
                primary_h,
                (0.0, 0.0, 1440.0, 900.0),
                (0.0, 40.0, 1440.0, 835.0),
                2.0,
                true,
            ),
            CocoaScreenMetrics::from_cocoa_frames(
                primary_h,
                (1440.0, 0.0, 1920.0, 1080.0),
                (1440.0, 0.0, 1920.0, 1055.0),
                1.0,
                false,
            ),
        ];
        let space = CocoaMultiDisplaySpace::new(&screens);
        let areas = space.all_monitor_work_areas();
        assert_eq!(areas.len(), 2);
        assert!(areas[0].is_primary);
        assert_eq!(areas[0].scale_factor, 2.0);
        assert_eq!(areas[0].rect, PhysicalRect::new(0, 50, 2880, 1670));
        assert!(!areas[1].is_primary);
        assert_eq!(areas[1].scale_factor, 1.0);
        assert_eq!(areas[1].rect.x, 2880);

        let pt = space.point_pts_to_phys(1500.0, 100.0);
        // Secondary monitor bottom-aligned at Cocoa y=0 starts at logical top y=-180 (physical -360).
        assert_eq!(pt, Some(PhysicalPoint { x: 2940, y: -80 }));
        assert_eq!(space.work_area_at_phys(2940, -80), Some(areas[1].rect));
        assert!(rect_covers_display(
            PhysicalRect::new(0, 0, 1440, 900),
            PhysicalRect::new(0, 0, 1440, 900),
            2
        ));
    }
}
