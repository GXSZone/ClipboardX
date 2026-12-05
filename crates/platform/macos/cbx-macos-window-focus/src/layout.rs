//! Pure-Rust mutually exclusive window role registry and popup placement geometry
//! for macOS hover preview, tray menu, and pin-sticker windows.

use std::sync::Mutex;

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_window_focus::{HoverPopupPlacement, WindowRole};

/// Converts a physical corner radius in pixels into AppKit logical points using `backing_scale`.
pub fn logical_corner_radius(phys_radius: i32, backing_scale: f64) -> f64 {
    let scale = if backing_scale.is_finite() && (0.5..=8.0).contains(&backing_scale) {
        backing_scale
    } else {
        1.0
    };
    (f64::from(phys_radius.max(0)) / scale).max(0.0)
}

/// Returns `true` when `(px, py)` falls inside the half-open physical rectangle `rect`.
pub const fn point_in_rect(rect: PhysicalRect, px: i32, py: i32) -> bool {
    px >= rect.x
        && px < rect.x.saturating_add(rect.width)
        && py >= rect.y
        && py < rect.y.saturating_add(rect.height)
}

/// Computes the top-left origin for a transient tray popup beside `anchor` inside `work_area`.
pub fn compute_transient_popup_origin(
    anchor: PhysicalPoint,
    visual_w: i32,
    visual_h: i32,
    work_area: PhysicalRect,
    margin: i32,
) -> PhysicalPoint {
    let m = margin.max(4);
    let wr = work_area.x.saturating_add(work_area.width);
    let wb = work_area.y.saturating_add(work_area.height);
    let min_x = work_area.x.saturating_add(m);
    let max_x = wr.saturating_sub(visual_w).saturating_sub(m).max(min_x);
    let min_y = work_area.y.saturating_add(m);
    let max_y = wb.saturating_sub(visual_h).saturating_sub(m).max(min_y);
    let x = anchor.x.saturating_sub(visual_w / 2).clamp(min_x, max_x);
    let y = if anchor.y.saturating_sub(visual_h).saturating_sub(m) >= min_y {
        anchor.y.saturating_sub(visual_h).saturating_sub(m)
    } else {
        anchor.y.saturating_add(m).clamp(min_y, max_y)
    };
    PhysicalPoint { x, y }
}

/// Computes hover preview popup frame and orientation (`on_left`) relative to `placement.main_rect`
/// and `work_area`.
pub fn compute_hover_popup_layout(
    work_area: PhysicalRect,
    placement: HoverPopupPlacement,
) -> (PhysicalRect, bool) {
    let main = placement.main_rect;
    let mr = main.x.saturating_add(main.width);
    let wr = work_area.x.saturating_add(work_area.width);
    let wb = work_area.y.saturating_add(work_area.height);
    let gap = placement.gap.max(0);
    let popup_w = placement.popup_width.max(24);
    let popup_h = placement.popup_height.max(24);
    let margin = placement.shadow_margin.max(4);

    let space_left = main.x.saturating_sub(work_area.x).saturating_sub(gap);
    let space_right = wr.saturating_sub(mr).saturating_sub(gap);
    let on_left = if space_left >= popup_w {
        true
    } else if space_right >= popup_w {
        false
    } else {
        space_left >= space_right
    };

    let min_x = work_area.x.saturating_add(margin);
    let max_x = wr.saturating_sub(popup_w).saturating_sub(margin).max(min_x);
    let x = if on_left {
        main.x
            .saturating_sub(gap)
            .saturating_sub(popup_w)
            .clamp(min_x, max_x)
    } else {
        mr.saturating_add(gap).clamp(min_x, max_x)
    };

    let min_y = work_area.y.saturating_add(margin);
    let max_y = wb.saturating_sub(popup_h).saturating_sub(margin).max(min_y);
    let y = placement.row_top_y.clamp(min_y, max_y);

    (PhysicalRect::new(x, y, popup_w, popup_h), on_left)
}

#[derive(Debug, Default)]
struct RoleState {
    main_panel: usize,
    hover_preview: usize,
    tray_menu: usize,
    pin_stickers: Vec<usize>,
}

impl RoleState {
    const fn new() -> Self {
        Self {
            main_panel: 0,
            hover_preview: 0,
            tray_menu: 0,
            pin_stickers: Vec::new(),
        }
    }

    fn role_of(&self, raw: usize) -> Option<WindowRole> {
        if raw == 0 {
            return None;
        }
        if self.main_panel == raw {
            Some(WindowRole::MainPanel)
        } else if self.hover_preview == raw {
            Some(WindowRole::HoverPreview)
        } else if self.tray_menu == raw {
            Some(WindowRole::TrayMenu)
        } else if self.pin_stickers.contains(&raw) {
            Some(WindowRole::PinSticker)
        } else {
            None
        }
    }

    fn clear_from_all(&mut self, raw: usize) {
        if self.main_panel == raw {
            self.main_panel = 0;
        }
        if self.hover_preview == raw {
            self.hover_preview = 0;
        }
        if self.tray_menu == raw {
            self.tray_menu = 0;
        }
        self.pin_stickers.retain(|&h| h != raw);
    }
}

/// Thread-safe mutually exclusive window handle registry for macOS window roles.
#[derive(Debug, Default)]
pub struct WindowRoleRegistry {
    state: Mutex<RoleState>,
}

impl WindowRoleRegistry {
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(RoleState::new()),
        }
    }

    pub fn register(&self, role: WindowRole, raw: usize) {
        self.register_with_liveness(role, raw, |_| true);
    }

    pub fn register_with_liveness<F>(&self, role: WindowRole, raw: usize, mut is_live: F)
    where
        F: FnMut(usize) -> bool,
    {
        if raw == 0 {
            return;
        }
        if let Ok(mut guard) = self.state.lock() {
            guard.clear_from_all(raw);
            match role {
                WindowRole::MainPanel => guard.main_panel = raw,
                WindowRole::HoverPreview => guard.hover_preview = raw,
                WindowRole::TrayMenu => guard.tray_menu = raw,
                WindowRole::PinSticker => {
                    guard.pin_stickers.retain(|&h| h != 0 && is_live(h));
                    if !guard.pin_stickers.contains(&raw) {
                        guard.pin_stickers.push(raw);
                    }
                }
            }
        }
    }

    pub fn unregister(&self, role: WindowRole) {
        if let Ok(mut guard) = self.state.lock() {
            match role {
                WindowRole::MainPanel => guard.main_panel = 0,
                WindowRole::HoverPreview => guard.hover_preview = 0,
                WindowRole::TrayMenu => guard.tray_menu = 0,
                WindowRole::PinSticker => guard.pin_stickers.clear(),
            }
        }
    }

    pub fn get(&self, role: WindowRole) -> usize {
        self.state
            .lock()
            .map(|guard| match role {
                WindowRole::MainPanel => guard.main_panel,
                WindowRole::HoverPreview => guard.hover_preview,
                WindowRole::TrayMenu => guard.tray_menu,
                WindowRole::PinSticker => guard.pin_stickers.last().copied().unwrap_or(0),
            })
            .unwrap_or(0)
    }

    pub fn is_reserved_for_other_role(&self, raw: usize, target_role: WindowRole) -> bool {
        raw != 0
            && self
                .state
                .lock()
                .ok()
                .and_then(|guard| guard.role_of(raw))
                .is_some_and(|existing| existing != target_role)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_registry_enforces_mutual_exclusion_and_prunes_dead_stickers() {
        let reg = WindowRoleRegistry::new();
        reg.register(WindowRole::MainPanel, 100);
        reg.register(WindowRole::HoverPreview, 200);
        reg.register(WindowRole::TrayMenu, 300);
        reg.register_with_liveness(WindowRole::PinSticker, 401, |_| true);
        reg.register_with_liveness(WindowRole::PinSticker, 402, |h| h != 401);

        assert_eq!(reg.get(WindowRole::MainPanel), 100);
        assert_eq!(reg.get(WindowRole::HoverPreview), 200);
        assert_eq!(reg.get(WindowRole::PinSticker), 402);
        assert!(reg.is_reserved_for_other_role(200, WindowRole::MainPanel));

        reg.register(WindowRole::MainPanel, 200);
        assert_eq!(reg.get(WindowRole::MainPanel), 200);
        assert_eq!(reg.get(WindowRole::HoverPreview), 0);
    }

    #[test]
    fn hover_and_tray_popup_layouts_stay_inside_work_area() {
        let work = PhysicalRect::new(0, 28, 1920, 1052);
        let placement = HoverPopupPlacement {
            main_rect: PhysicalRect::new(1560, 120, 340, 460),
            row_top_y: 260,
            popup_width: 300,
            popup_height: 110,
            corner_radius: 28,
            shadow_margin: 8,
            gap: 8,
        };
        let (rect, on_left) = compute_hover_popup_layout(work, placement);
        assert!(on_left);
        assert_eq!(rect.x, 1560 - 8 - 300);
        // Fit-to-card layout matches card dimensions 1:1 with zero surplus canvas height.
        assert_eq!(rect.width, 300);
        assert_eq!(rect.height, 110);
        assert!(point_in_rect(rect, rect.x + 10, rect.y + 10));
        assert_eq!(logical_corner_radius(28, 2.0), 14.0);
        assert_eq!(logical_corner_radius(14, 0.0), 14.0);

        let tray =
            compute_transient_popup_origin(PhysicalPoint { x: 1850, y: 24 }, 220, 180, work, 8);
        assert!(tray.y >= work.y + 8);
    }
}
