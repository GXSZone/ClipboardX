//! Auxiliary popup (`HoverPreview` and `TrayMenu`) role registration, multi-monitor positioning,
//! fit-to-card native `CALayer` surface rounding, focus handoff, and cursor hit-testing.

use std::ffi::c_void;
use std::ptr::null_mut;

use cbx_model::{
    HoverPopupPlacement, ScreenRect, WindowRole, compute_hover_popup_layout,
    compute_transient_popup_origin, global_window_chrome, global_window_roles, point_in_rect,
};

use crate::objc_ffi::{
    AutoreleasePool, NS_FLOATING_WINDOW_LEVEL, cls, cocoa_frame_to_phys_rect,
    cursor_screen_pos_phys, monitor_work_area_at_phys, msg_bool0, msg_f64_0, msg_ptr0,
    msg_ptr1_usize, msg_rect0, msg_usize0, msg_void_set_frame, msg_void0, msg_void1_bool,
    msg_void1_f64, msg_void1_isize, msg_void1_ptr, msg_void1_usize, phys_rect_to_cocoa, sel,
    shared_application, snapshot_display_space,
};
use crate::{
    POPUP_VISIBLE_COLLECTION_BEHAVIOR, popup_collection_behavior, popup_logical_corner_radius,
};

unsafe fn is_nswindow_live(ptr: *mut c_void) -> bool {
    if ptr.is_null() {
        return false;
    }
    // SAFETY: Verifies `ptr` is still present in `[NSApp windows]` before messaging it.
    unsafe {
        let app = shared_application();
        let windows = msg_ptr0(app, sel(c"windows"));
        let count = msg_usize0(windows, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        for i in 0..count {
            if msg_ptr1_usize(windows, obj_at, i) == ptr {
                return true;
            }
        }
        false
    }
}

pub(crate) unsafe fn resolve_role_window(role: WindowRole) -> Option<*mut c_void> {
    let roles = global_window_roles();
    let cached = roles.get(role) as *mut c_void;
    // SAFETY: Checks whether the cached `NSWindow*` is still live inside `[NSApp windows]`.
    if !cached.is_null() && unsafe { is_nswindow_live(cached) } {
        return Some(cached);
    }
    if role != WindowRole::Main {
        return None;
    }
    // SAFETY: Falls back to key or first visible `NSWindow` not reserved for another role.
    unsafe {
        let app = shared_application();
        let key = msg_ptr0(app, sel(c"keyWindow"));
        if !key.is_null() && !roles.is_reserved_for_other_role(key as usize, role) {
            roles.register(role, key as usize);
            return Some(key);
        }
        let windows = msg_ptr0(app, sel(c"windows"));
        let count = msg_usize0(windows, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let is_visible = sel(c"isVisible");
        for i in 0..count {
            let win = msg_ptr1_usize(windows, obj_at, i);
            if !win.is_null()
                && !roles.is_reserved_for_other_role(win as usize, role)
                && msg_bool0(win, is_visible)
            {
                roles.register(role, win as usize);
                return Some(win);
            }
        }
        None
    }
}

pub(crate) fn capture_active_window_for_role(role: WindowRole) {
    let _pool = AutoreleasePool::new();
    let roles = global_window_roles();
    // SAFETY: Captures the currently key or most recently added visible unreserved `NSWindow`.
    unsafe {
        let app = shared_application();
        let key = msg_ptr0(app, sel(c"keyWindow"));
        if !key.is_null() && !roles.is_reserved_for_other_role(key as usize, role) {
            roles.register(role, key as usize);
            return;
        }
        let windows = msg_ptr0(app, sel(c"windows"));
        let count = msg_usize0(windows, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let is_visible = sel(c"isVisible");
        for i in (0..count).rev() {
            let win = msg_ptr1_usize(windows, obj_at, i);
            if !win.is_null()
                && !roles.is_reserved_for_other_role(win as usize, role)
                && msg_bool0(win, is_visible)
            {
                roles.register(role, win as usize);
                return;
            }
        }
    }
}

unsafe fn window_visual_rect_phys(win: *mut c_void) -> ScreenRect {
    // SAFETY: Caller verified `win` is a live `NSWindow*`.
    let frame = unsafe { msg_rect0(win, sel(c"frame")) };
    cocoa_frame_to_phys_rect(frame)
}

unsafe fn set_window_bounds_phys(win: *mut c_void, x: i32, y: i32, w: i32, h: i32) {
    let rect = phys_rect_to_cocoa(x, y, w, h);
    // SAFETY: Caller verified `win` is a live `NSWindow*`.
    unsafe {
        msg_void_set_frame(win, rect, true, false);
    }
}

unsafe fn window_backing_scale(win: *mut c_void, fallback_scale: f64) -> f64 {
    // SAFETY: Caller verified `win` is a live `NSWindow*`.
    let raw = unsafe { msg_f64_0(win, sel(c"backingScaleFactor")) };
    if raw.is_finite() && (0.5..=8.0).contains(&raw) {
        raw
    } else if fallback_scale.is_finite() && (0.5..=8.0).contains(&fallback_scale) {
        fallback_scale
    } else {
        1.0
    }
}

unsafe fn apply_fit_to_card_native_surface(win: *mut c_void, corner_radius_pt: f64) {
    if win.is_null() {
        return;
    }
    // SAFETY: Caller verified `win` is a live `NSWindow*`; configures standard AppKit /
    // CoreAnimation transparency, rounded layer clipping, and hardware WindowServer shadow.
    unsafe {
        msg_void1_bool(win, sel(c"setOpaque:"), false);
        let clear = msg_ptr0(cls(c"NSColor"), sel(c"clearColor"));
        if !clear.is_null() {
            msg_void1_ptr(win, sel(c"setBackgroundColor:"), clear);
        }
        let radius_pt = if corner_radius_pt.is_finite() {
            corner_radius_pt.max(0.0)
        } else {
            0.0
        };
        let content_view = msg_ptr0(win, sel(c"contentView"));
        if !content_view.is_null() {
            msg_void1_bool(content_view, sel(c"setWantsLayer:"), true);
            let layer = msg_ptr0(content_view, sel(c"layer"));
            if !layer.is_null() {
                msg_void1_f64(layer, sel(c"setCornerRadius:"), radius_pt);
                msg_void1_bool(layer, sel(c"setMasksToBounds:"), true);
            }
        }
        msg_void1_bool(win, sel(c"setHasShadow:"), true);
    }
}

pub(crate) fn main_window_visual_rect_phys() -> Option<ScreenRect> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries validated main `NSWindow` frame mapped via `CocoaMultiDisplaySpace`.
    unsafe {
        let win = resolve_role_window(WindowRole::Main)?;
        Some(window_visual_rect_phys(win))
    }
}

pub(crate) fn configure_transient_popup(
    phys_anchor_x: i32,
    phys_anchor_y: i32,
    phys_visual_w: i32,
    phys_visual_h: i32,
    phys_shadow_margin: i32,
) {
    global_window_chrome().set_tray_shadow_margin_phys(phys_shadow_margin);
    let _pool = AutoreleasePool::new();
    let Some(work) = monitor_work_area_at_phys(phys_anchor_x, phys_anchor_y).or_else(|| {
        let (cx, cy) = cursor_screen_pos_phys()?;
        monitor_work_area_at_phys(cx, cy)
    }) else {
        return;
    };
    let (x, y) = compute_transient_popup_origin(
        phys_anchor_x,
        phys_anchor_y,
        phys_visual_w,
        phys_visual_h,
        work,
        phys_shadow_margin.max(8),
    );
    // SAFETY: Positions the registered tray menu `NSWindow` floating beside the tray anchor.
    unsafe {
        if let Some(win) = resolve_role_window(WindowRole::TrayMenu) {
            msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL + 1);
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                POPUP_VISIBLE_COLLECTION_BEHAVIOR,
            );
            apply_fit_to_card_native_surface(win, 12.0);
            set_window_bounds_phys(win, x, y, phys_visual_w, phys_visual_h);
            msg_void0(win, sel(c"invalidateShadow"));
            msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

pub(crate) fn position_hover_preview(placement: HoverPopupPlacement) -> bool {
    let Some(main_rect) = main_window_visual_rect_phys() else {
        return true;
    };
    let main_center = (
        main_rect.0 + (main_rect.2 - main_rect.0) / 2,
        main_rect.1 + (main_rect.3 - main_rect.1) / 2,
    );
    let work =
        monitor_work_area_at_phys(main_center.0, main_center.1).unwrap_or((0, 0, 1920, 1080));
    let (_, on_left, card_rect) = compute_hover_popup_layout(main_rect, work, placement);
    global_window_chrome().set_hover_card_rect_phys(Some(card_rect));

    let card_w = (card_rect.2 - card_rect.0).max(24);
    let card_h = (card_rect.3 - card_rect.1).max(24);
    let (_, display_space) = snapshot_display_space();
    let fallback_scale =
        display_space.scale_for_point_phys(card_rect.0 + card_w / 2, card_rect.1 + card_h / 2);

    let _pool = AutoreleasePool::new();
    // SAFETY: Fits the hover preview `NSWindow` tightly to `card_rect` with clipped rounded
    // corners, recomputes native WindowServer drop shadow via `invalidateShadow`, and orders
    // the window front without stealing main-panel focus.
    unsafe {
        if let Some(win) = resolve_role_window(WindowRole::HoverPreview) {
            msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL + 1);
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                popup_collection_behavior(true),
            );
            let scale = window_backing_scale(win, fallback_scale);
            let radius_pt = popup_logical_corner_radius(placement.phys_card_radius, scale);
            apply_fit_to_card_native_surface(win, radius_pt);
            set_window_bounds_phys(win, card_rect.0, card_rect.1, card_w, card_h);
            msg_void0(win, sel(c"invalidateShadow"));
            msg_void0(win, sel(c"orderFrontRegardless"));
        }
    }
    on_left
}

pub(crate) fn hide_hover_preview() {
    restore_main_focus_from_hover_preview();
    global_window_chrome().set_hover_card_rect_phys(None);
    let _pool = AutoreleasePool::new();
    // SAFETY: Switches cached hover preview `NSWindow` to hidden-state MoveToActiveSpace
    // behavior and orders it out without destroying its backing surface.
    unsafe {
        if let Some(win) = resolve_role_window(WindowRole::HoverPreview) {
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                popup_collection_behavior(false),
            );
            msg_void1_ptr(win, sel(c"orderOut:"), null_mut());
        }
    }
}

pub(crate) fn activate_hover_preview(own_process_foreground: bool) {
    if !own_process_foreground {
        return;
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Makes the visible hover preview `NSWindow` key in-place for text selection.
    unsafe {
        if let Some(win) = resolve_role_window(WindowRole::HoverPreview)
            && msg_bool0(win, sel(c"isVisible"))
        {
            msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

pub(crate) fn restore_main_focus_from_hover_preview() {
    let _pool = AutoreleasePool::new();
    let roles = global_window_roles();
    // SAFETY: Returns key status to the main `NSWindow` only when hover preview currently holds it.
    unsafe {
        let app = shared_application();
        let key = msg_ptr0(app, sel(c"keyWindow"));
        let preview = roles.get(WindowRole::HoverPreview) as *mut c_void;
        if !preview.is_null()
            && key == preview
            && let Some(main) = resolve_role_window(WindowRole::Main)
            && msg_bool0(main, sel(c"isVisible"))
        {
            msg_void1_ptr(main, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

pub(crate) fn cursor_over_main_window() -> Option<bool> {
    let (cx, cy) = cursor_screen_pos_phys()?;
    let _pool = AutoreleasePool::new();
    // SAFETY: Checks main `NSWindow` visibility and tests cursor against its physical bounds.
    unsafe {
        let win = resolve_role_window(WindowRole::Main)?;
        if !msg_bool0(win, sel(c"isVisible")) {
            return Some(false);
        }
        let rect = window_visual_rect_phys(win);
        Some(point_in_rect(rect, cx, cy))
    }
}

pub(crate) fn cursor_over_hover_preview() -> Option<bool> {
    let (cx, cy) = cursor_screen_pos_phys()?;
    if let Some(rect) = global_window_chrome().hover_card_rect_phys() {
        return Some(point_in_rect(rect, cx, cy));
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries validated hover preview `NSWindow` frame when cached card rect is absent.
    unsafe {
        let win = resolve_role_window(WindowRole::HoverPreview)?;
        if !msg_bool0(win, sel(c"isVisible")) {
            return Some(false);
        }
        let rect = window_visual_rect_phys(win);
        Some(point_in_rect(rect, cx, cy))
    }
}

pub(crate) fn cursor_over_tray_menu() -> Option<bool> {
    let (cx, cy) = cursor_screen_pos_phys()?;
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries validated tray menu `NSWindow` visibility and physical bounds.
    unsafe {
        let win = resolve_role_window(WindowRole::TrayMenu)?;
        if !msg_bool0(win, sel(c"isVisible")) {
            return Some(false);
        }
        let rect = window_visual_rect_phys(win);
        Some(point_in_rect(rect, cx, cy))
    }
}
