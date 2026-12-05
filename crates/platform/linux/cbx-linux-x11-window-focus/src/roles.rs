//! Mutually exclusive window role registry, `WM_CLASS` parsing, and popup layout geometry
//! for Linux X11 focus and auxiliary window management.

use std::sync::Mutex;

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_window_focus::{HoverPopupPlacement, WindowRole};

/// Parses X11 `WM_CLASS` property bytes (`instance\0class\0`) into `(instance, class)`.
pub fn parse_wm_class_bytes(bytes: &[u8]) -> (Option<String>, Option<String>) {
    let mut parts = bytes
        .split(|&b| b == 0)
        .filter(|seg| !seg.is_empty())
        .map(|seg| String::from_utf8_lossy(seg).trim().to_owned())
        .filter(|s| !s.is_empty());
    let instance = parts.next();
    let class_name = parts.next();
    (instance, class_name)
}

/// Returns `true` when `(px, py)` lies within half-open `rect`.
pub const fn point_in_rect(rect: PhysicalRect, px: i32, py: i32) -> bool {
    rect.width > 0
        && rect.height > 0
        && px >= rect.x
        && px < rect.x.saturating_add(rect.width)
        && py >= rect.y
        && py < rect.y.saturating_add(rect.height)
}

/// Computes the top-left visual origin for a transient tray popup near `anchor`.
pub fn compute_transient_popup_origin(
    anchor: PhysicalPoint,
    visual_w: i32,
    visual_h: i32,
    work_area: PhysicalRect,
    margin: i32,
) -> PhysicalPoint {
    let m = margin.max(4);
    let min_x = work_area.x.saturating_add(m);
    let max_x = work_area
        .x
        .saturating_add(work_area.width)
        .saturating_sub(visual_w)
        .saturating_sub(m)
        .max(min_x);
    let min_y = work_area.y.saturating_add(m);
    let max_y = work_area
        .y
        .saturating_add(work_area.height)
        .saturating_sub(visual_h)
        .saturating_sub(m)
        .max(min_y);

    let x = anchor.x.saturating_sub(visual_w / 2).clamp(min_x, max_x);
    let above_y = anchor.y.saturating_sub(visual_h).saturating_sub(m);
    let y = if above_y >= min_y {
        above_y
    } else {
        anchor.y.saturating_add(m).clamp(min_y, max_y)
    };
    PhysicalPoint { x, y }
}

/// Computes hover preview popup outer origin, `on_left` orientation, and card bounding rect.
pub fn compute_hover_popup_layout(
    placement: HoverPopupPlacement,
    work_area: PhysicalRect,
) -> (PhysicalPoint, bool, PhysicalRect) {
    let main = placement.main_rect;
    let gap = placement.gap.max(0);
    let shadow = placement.shadow_margin.max(0);
    let card_w = placement.popup_width.max(24);
    let card_h = placement.popup_height.max(24);

    let main_right = main.x.saturating_add(main.width);
    let work_right = work_area.x.saturating_add(work_area.width);
    let work_bottom = work_area.y.saturating_add(work_area.height);

    let space_left = main.x.saturating_sub(work_area.x).saturating_sub(gap);
    let space_right = work_right.saturating_sub(main_right).saturating_sub(gap);
    let on_left = if space_left >= card_w {
        true
    } else if space_right >= card_w {
        false
    } else {
        space_left >= space_right
    };

    let min_x = work_area.x.saturating_add(4);
    let max_x = work_right
        .saturating_sub(card_w)
        .saturating_sub(4)
        .max(min_x);
    let card_x = if on_left {
        main.x.saturating_sub(gap).saturating_sub(card_w).max(min_x)
    } else {
        main_right.saturating_add(gap).min(max_x)
    };

    let min_y = work_area.y.saturating_add(4);
    let max_y = work_bottom
        .saturating_sub(card_h)
        .saturating_sub(4)
        .max(min_y);
    let card_y = placement.row_top_y.clamp(min_y, max_y);

    let origin = PhysicalPoint {
        x: card_x.saturating_sub(shadow),
        y: card_y.saturating_sub(shadow),
    };
    let card_rect = PhysicalRect::new(card_x, card_y, card_w, card_h);
    (origin, on_left, card_rect)
}

struct RoleSlots {
    main: usize,
    hover_preview: usize,
    tray_menu: usize,
    pin_stickers: Vec<usize>,
}

impl RoleSlots {
    const fn new() -> Self {
        Self {
            main: 0,
            hover_preview: 0,
            tray_menu: 0,
            pin_stickers: Vec::new(),
        }
    }

    fn role_of(&self, raw: usize) -> Option<WindowRole> {
        if raw == 0 {
            return None;
        }
        if self.main == raw {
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

    fn clear_raw(&mut self, raw: usize) {
        if self.main == raw {
            self.main = 0;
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

/// Thread-safe mutually exclusive window role registry for X11 window IDs.
pub struct X11WindowRoleRegistry {
    slots: Mutex<RoleSlots>,
}

impl Default for X11WindowRoleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl X11WindowRoleRegistry {
    pub const fn new() -> Self {
        Self {
            slots: Mutex::new(RoleSlots::new()),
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
        if let Ok(mut slots) = self.slots.lock() {
            slots.clear_raw(raw);
            match role {
                WindowRole::MainPanel => slots.main = raw,
                WindowRole::HoverPreview => slots.hover_preview = raw,
                WindowRole::TrayMenu => slots.tray_menu = raw,
                WindowRole::PinSticker => {
                    slots.pin_stickers.retain(|&h| h != 0 && is_live(h));
                    if !slots.pin_stickers.contains(&raw) {
                        slots.pin_stickers.push(raw);
                    }
                }
            }
        }
    }

    pub fn unregister(&self, role: WindowRole) {
        if let Ok(mut slots) = self.slots.lock() {
            match role {
                WindowRole::MainPanel => slots.main = 0,
                WindowRole::HoverPreview => slots.hover_preview = 0,
                WindowRole::TrayMenu => slots.tray_menu = 0,
                WindowRole::PinSticker => slots.pin_stickers.clear(),
            }
        }
    }

    pub fn get(&self, role: WindowRole) -> usize {
        self.slots
            .lock()
            .map(|slots| match role {
                WindowRole::MainPanel => slots.main,
                WindowRole::HoverPreview => slots.hover_preview,
                WindowRole::TrayMenu => slots.tray_menu,
                WindowRole::PinSticker => slots.pin_stickers.last().copied().unwrap_or(0),
            })
            .unwrap_or(0)
    }

    pub fn is_reserved_for_other_role(&self, raw: usize, target: WindowRole) -> bool {
        raw != 0
            && self
                .slots
                .lock()
                .ok()
                .and_then(|s| s.role_of(raw))
                .is_some_and(|existing| existing != target)
    }
}
