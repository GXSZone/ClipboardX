//! Pure display geometry helpers for Linux X11/XRandR and Wayland fallback sessions.

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::MonitorWorkArea;

/// Safe default primary display work area returned when Wayland hides global display geometry
/// and no X11/XRandR connection is available.
pub const WAYLAND_FALLBACK_WORK_AREA: PhysicalRect = PhysicalRect::new(0, 0, 1920, 1080);

/// Returns a single-monitor fallback work area for pure Wayland sessions.
pub fn wayland_fallback_monitors() -> Vec<MonitorWorkArea> {
    vec![MonitorWorkArea {
        rect: WAYLAND_FALLBACK_WORK_AREA,
        scale_factor: 1.0,
        is_primary: true,
    }]
}

/// Returns `true` when `(px, py)` lies within the half-open rectangle `rect`.
pub const fn point_in_rect(rect: PhysicalRect, px: i32, py: i32) -> bool {
    let right = rect.x.saturating_add(rect.width);
    let bottom = rect.y.saturating_add(rect.height);
    rect.width > 0 && rect.height > 0 && px >= rect.x && px < right && py >= rect.y && py < bottom
}

/// Parses EWMH `_NET_WORKAREA` 4-tuples `(x, y, width, height)` into [`PhysicalRect`] values.
pub fn parse_net_workarea_quads(values: &[u64]) -> Vec<PhysicalRect> {
    values
        .as_chunks::<4>()
        .0
        .iter()
        .filter_map(|&[raw_x, raw_y, raw_w, raw_h]| {
            let x = i32::try_from(raw_x).ok()?;
            let y = i32::try_from(raw_y).ok()?;
            let width = i32::try_from(raw_w).ok()?;
            let height = i32::try_from(raw_h).ok()?;
            if width > 0 && height > 0 {
                Some(PhysicalRect::new(x, y, width, height))
            } else {
                None
            }
        })
        .collect()
}

/// Intersects a monitor rectangle with the global `_NET_WORKAREA` rectangle so primary docks and
/// panels are excluded while non-overlapping secondary monitors retain their full bounds.
pub fn intersect_monitor_with_workarea(
    monitor: PhysicalRect,
    workarea: PhysicalRect,
) -> PhysicalRect {
    let m_right = monitor.x.saturating_add(monitor.width);
    let m_bottom = monitor.y.saturating_add(monitor.height);
    let w_right = workarea.x.saturating_add(workarea.width);
    let w_bottom = workarea.y.saturating_add(workarea.height);

    let left = monitor.x.max(workarea.x);
    let top = monitor.y.max(workarea.y);
    let right = m_right.min(w_right);
    let bottom = m_bottom.min(w_bottom);

    if right > left && bottom > top {
        PhysicalRect::new(left, top, right - left, bottom - top)
    } else {
        monitor
    }
}

/// Picks the work area containing `point`, or the nearest work area by clamped Manhattan distance.
pub fn select_work_area_for_point(
    areas: &[MonitorWorkArea],
    point: PhysicalPoint,
) -> Option<PhysicalRect> {
    if let Some(hit) = areas
        .iter()
        .find(|m| point_in_rect(m.rect, point.x, point.y))
    {
        return Some(hit.rect);
    }
    areas
        .iter()
        .min_by_key(|m| {
            let r = m.rect;
            let right = r.x.saturating_add(r.width).max(r.x);
            let bottom = r.y.saturating_add(r.height).max(r.y);
            let cx = point.x.clamp(r.x, right);
            let cy = point.y.clamp(r.y, bottom);
            i64::from((point.x - cx).abs()) + i64::from((point.y - cy).abs())
        })
        .map(|m| m.rect)
}

/// Returns `true` when `window` covers `display` within `tolerance` physical pixels on each side.
pub const fn rect_covers_display(
    window: PhysicalRect,
    display: PhysicalRect,
    tolerance: i32,
) -> bool {
    if display.width <= 0 || display.height <= 0 || window.width <= 0 || window.height <= 0 {
        return false;
    }
    let tol = if tolerance < 0 { 0 } else { tolerance };
    let w_right = window.x.saturating_add(window.width);
    let w_bottom = window.y.saturating_add(window.height);
    let d_right = display.x.saturating_add(display.width);
    let d_bottom = display.y.saturating_add(display.height);

    window.x <= display.x.saturating_add(tol)
        && window.y <= display.y.saturating_add(tol)
        && w_right >= d_right.saturating_sub(tol)
        && w_bottom >= d_bottom.saturating_sub(tol)
}

/// Computes the physical center point of `rect`.
pub const fn rect_center(rect: PhysicalRect) -> PhysicalPoint {
    PhysicalPoint {
        x: rect.x.saturating_add(rect.width / 2),
        y: rect.y.saturating_add(rect.height / 2),
    }
}
