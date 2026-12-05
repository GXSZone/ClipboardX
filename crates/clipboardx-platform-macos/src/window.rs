//! macOS AppKit `NSWindow` role management, menu-bar Accessory activation policy,
//! multi-Space floating z-order, and Hover/Tray/Pin popup coordination (`WindowBackend`).

/// `NSWindowCollectionBehaviorCanJoinAllSpaces` (`1 << 0`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
/// `NSWindowCollectionBehaviorMoveToActiveSpace` (`1 << 1`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE: usize = 1 << 1;
/// `NSWindowCollectionBehaviorStationary` (`1 << 4`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
/// `NSWindowCollectionBehaviorFullScreenAuxiliary` (`1 << 8`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY: usize = 1 << 8;

/// `NSWindowSharingNone` (`0`): excludes window content from screen capture / screen sharing.
pub const NS_WINDOW_SHARING_NONE: usize = 0;
/// `NSWindowSharingReadOnly` (`1`): default macOS window sharing mode.
pub const NS_WINDOW_SHARING_READ_ONLY: usize = 1;

/// Collection behavior applied when hiding the main panel (EcoPaste #892/#858).
///
/// Uses `MOVE_TO_ACTIVE_SPACE` instead of `CAN_JOIN_ALL_SPACES` so the next invocation on any
/// external display or full-screen Space relocates to the active Space rather than staying
/// pinned to a stale Space.
pub const MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
    | NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

/// Collection behavior applied when showing or foregrounding the main panel (EcoPaste #892/#858).
///
/// Joins all Spaces as a stationary full-screen auxiliary window so the panel stays reliably
/// visible above full-screen apps and secondary monitors.
pub const MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
    | NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

/// Returns the AppKit `NSWindowCollectionBehavior` bitmask for the main panel's visibility state.
pub const fn main_window_collection_behavior(visible: bool) -> usize {
    if visible {
        MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR
    } else {
        MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR
    }
}

/// Maps ClipboardX capture-protection state to AppKit `NSWindowSharingType`.
pub const fn sharing_type_for_capture_protection(enabled: bool) -> usize {
    if enabled {
        NS_WINDOW_SHARING_NONE
    } else {
        NS_WINDOW_SHARING_READ_ONLY
    }
}

/// Converts a physical corner radius in pixels into AppKit logical points using `backing_scale`.
pub fn logical_corner_radius(phys_radius: i32, backing_scale: f64) -> f64 {
    let scale = if backing_scale.is_finite() && (0.5..=8.0).contains(&backing_scale) {
        backing_scale
    } else {
        1.0
    };
    (f64::from(phys_radius.max(0)) / scale).max(0.0)
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::ffi::c_void;
    use std::ptr::null_mut;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use clipboardx_platform_shared::{
        DisplayBackend, FocusBackend, HoverPopupPlacement, ScreenPoint, ScreenRect, WindowBackend,
        WindowResizeEdge, WindowRole, WindowRoleRegistry, clamp_origin_in_work_area,
        compute_hover_popup_layout, compute_transient_popup_origin, point_in_rect,
    };

    use super::{
        MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR, logical_corner_radius,
        main_window_collection_behavior, sharing_type_for_capture_protection,
    };
    use crate::MacOsBackend;
    use crate::display::{
        cocoa_frame_to_phys_rect, phys_rect_to_cocoa_frame, snapshot_display_space,
    };
    use crate::objc_bridge::{
        AutoreleasePool, NS_FLOATING_WINDOW_LEVEL, NS_NORMAL_WINDOW_LEVEL, cls,
        ensure_accessory_activation_policy, msg_bool0, msg_f64_0, msg_ptr0, msg_ptr1_usize,
        msg_rect0, msg_usize0, msg_void_set_frame, msg_void0, msg_void1_bool, msg_void1_f64,
        msg_void1_isize, msg_void1_ptr, msg_void1_usize, sel, shared_application,
    };

    static WINDOW_ROLES: WindowRoleRegistry = WindowRoleRegistry::new();
    static HOVER_CARD_RECT_PHYS: Mutex<Option<ScreenRect>> = Mutex::new(None);
    static DESIRED_CAPTURE_PROTECTION: AtomicBool = AtomicBool::new(false);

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

    unsafe fn apply_sharing_type_to_nswindow(win: *mut c_void, enabled: bool) {
        if win.is_null() {
            return;
        }
        // SAFETY: Caller verified `win` is a live `NSWindow*`; `setSharingType:` accepts
        // `NSWindowSharingType` (`NSUInteger`: `0` = `NSWindowSharingNone`, `1` = `NSWindowSharingReadOnly`).
        unsafe {
            msg_void1_usize(
                win,
                sel(c"setSharingType:"),
                sharing_type_for_capture_protection(enabled),
            );
        }
    }

    unsafe fn apply_collection_behavior_to_nswindow(win: *mut c_void, visible: bool) {
        if win.is_null() {
            return;
        }
        // SAFETY: Caller verified `win` is a live `NSWindow*`; `setCollectionBehavior:` accepts
        // mutually consistent `NSWindowCollectionBehavior` bitflags (`NSUInteger`).
        unsafe {
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                main_window_collection_behavior(visible),
            );
        }
    }

    unsafe fn preserve_capture_protection_if_enabled(win: *mut c_void) {
        if DESIRED_CAPTURE_PROTECTION.load(Ordering::Acquire) {
            // SAFETY: Caller verified `win` is a live main `NSWindow*`.
            unsafe {
                apply_sharing_type_to_nswindow(win, true);
            }
        }
    }

    unsafe fn register_role_window(role: WindowRole, win: *mut c_void) {
        if win.is_null() {
            return;
        }
        if role == WindowRole::PinSticker {
            WINDOW_ROLES.register_with_liveness(role, win as usize, |h| {
                // SAFETY: Validates cached sticker `NSWindow*` against `[NSApp windows]`.
                unsafe { is_nswindow_live(h as *mut c_void) }
            });
        } else {
            WINDOW_ROLES.register(role, win as usize);
            if role == WindowRole::Main {
                // SAFETY: `win` is a newly registered live main `NSWindow*`.
                unsafe {
                    preserve_capture_protection_if_enabled(win);
                }
            }
        }
    }

    unsafe fn resolve_role_window(role: WindowRole) -> Option<*mut c_void> {
        let cached = WINDOW_ROLES.get(role) as *mut c_void;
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
            if !key.is_null() && !WINDOW_ROLES.is_reserved_for_other_role(key as usize, role) {
                register_role_window(role, key);
                return Some(key);
            }
            let windows = msg_ptr0(app, sel(c"windows"));
            let count = msg_usize0(windows, sel(c"count"));
            let obj_at = sel(c"objectAtIndex:");
            let is_visible = sel(c"isVisible");
            for i in 0..count {
                let win = msg_ptr1_usize(windows, obj_at, i);
                if !win.is_null()
                    && !WINDOW_ROLES.is_reserved_for_other_role(win as usize, role)
                    && msg_bool0(win, is_visible)
                {
                    register_role_window(role, win);
                    return Some(win);
                }
            }
            None
        }
    }

    unsafe fn capture_active_window_for_role(role: WindowRole) {
        let _pool = AutoreleasePool::new();
        // SAFETY: Captures the currently key or most recently added visible unreserved `NSWindow`.
        unsafe {
            let app = shared_application();
            let key = msg_ptr0(app, sel(c"keyWindow"));
            if !key.is_null() && !WINDOW_ROLES.is_reserved_for_other_role(key as usize, role) {
                register_role_window(role, key);
                return;
            }
            let windows = msg_ptr0(app, sel(c"windows"));
            let count = msg_usize0(windows, sel(c"count"));
            let obj_at = sel(c"objectAtIndex:");
            let is_visible = sel(c"isVisible");
            for i in (0..count).rev() {
                let win = msg_ptr1_usize(windows, obj_at, i);
                if !win.is_null()
                    && !WINDOW_ROLES.is_reserved_for_other_role(win as usize, role)
                    && msg_bool0(win, is_visible)
                {
                    register_role_window(role, win);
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
        let rect = phys_rect_to_cocoa_frame(x, y, w, h);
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

    /// Configures a fit-to-card macOS popup `NSWindow` with transparent backing, clipped rounded
    /// `CALayer` content view, and native WindowServer outer shadow (no surplus transparent canvas).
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

    impl WindowBackend for MacOsBackend {
        fn remember_own_window_hwnd() {
            let _pool = AutoreleasePool::new();
            // SAFETY: Keeps menu-bar-only Accessory policy and registers active main `NSWindow*`.
            unsafe {
                ensure_accessory_activation_policy();
                capture_active_window_for_role(WindowRole::Main);
            }
        }

        fn reset_own_window_hwnd() {
            let _pool = AutoreleasePool::new();
            // SAFETY: Switches any still-live main `NSWindow` to hidden-state MoveToActiveSpace
            // behavior before unregistering the role handle, preserving capture protection and
            // Accessory activation policy so no dead Dock icon remains.
            unsafe {
                let cached = WINDOW_ROLES.get(WindowRole::Main) as *mut c_void;
                if !cached.is_null() && is_nswindow_live(cached) {
                    apply_collection_behavior_to_nswindow(cached, false);
                    preserve_capture_protection_if_enabled(cached);
                }
                WINDOW_ROLES.unregister(WindowRole::Main);
                ensure_accessory_activation_policy();
            }
        }

        fn register_hover_preview_hwnd() {
            // SAFETY: Registers newly created hover preview `NSWindow*` into `WINDOW_ROLES`.
            unsafe {
                capture_active_window_for_role(WindowRole::HoverPreview);
            }
        }

        fn reset_hover_preview_popup_hwnd() {
            WINDOW_ROLES.unregister(WindowRole::HoverPreview);
            if let Ok(mut guard) = HOVER_CARD_RECT_PHYS.lock() {
                *guard = None;
            }
        }

        fn register_tray_popup_hwnd() {
            // SAFETY: Registers newly created tray popup `NSWindow*` into `WINDOW_ROLES`.
            unsafe {
                capture_active_window_for_role(WindowRole::TrayMenu);
            }
        }

        fn reset_transient_popup_hwnd() {
            WINDOW_ROLES.unregister(WindowRole::TrayMenu);
        }

        fn set_own_window_topmost(topmost: bool) {
            let _pool = AutoreleasePool::new();
            // SAFETY: Updates main `NSWindow` level and visible full-screen Spaces behavior.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    let level = if topmost {
                        NS_FLOATING_WINDOW_LEVEL
                    } else {
                        NS_NORMAL_WINDOW_LEVEL
                    };
                    msg_void1_isize(win, sel(c"setLevel:"), level);
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                }
            }
        }

        fn set_own_window_capture_protection(enabled: bool) -> bool {
            DESIRED_CAPTURE_PROTECTION.store(enabled, Ordering::Release);
            let _pool = AutoreleasePool::new();
            // SAFETY: Applies `NSWindow.setSharingType:` to the registered main window (falling back
            // to `[NSApp mainWindow]` when available).
            unsafe {
                let target = resolve_role_window(WindowRole::Main).or_else(|| {
                    let app = shared_application();
                    let main_win = msg_ptr0(app, sel(c"mainWindow"));
                    (!main_win.is_null()).then_some(main_win)
                });
                let Some(win) = target else {
                    return false;
                };
                apply_sharing_type_to_nswindow(win, enabled);
                true
            }
        }

        fn bring_own_window_to_front(keep_topmost: bool) {
            Self::set_own_window_topmost(keep_topmost);
            let _pool = AutoreleasePool::new();
            // SAFETY: Preserves Accessory policy and capture protection, activates ClipboardX,
            // enforces visible all-Spaces collection behavior, and raises its main `NSWindow`.
            unsafe {
                ensure_accessory_activation_policy();
                let app = shared_application();
                msg_void1_bool(app, sel(c"activateIgnoringOtherApps:"), true);
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                    msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
                }
            }
        }

        fn configure_custom_shadow_window(phys_shadow_margin: i32, phys_corner_radius: i32) {
            let _ = (phys_shadow_margin, phys_corner_radius);
            let _pool = AutoreleasePool::new();
            // SAFETY: Preserves Accessory policy & capture protection and ensures borderless
            // transparency with visible multi-Space collection behavior.
            unsafe {
                ensure_accessory_activation_policy();
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    msg_void1_bool(win, sel(c"setOpaque:"), false);
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                }
            }
        }

        fn configure_transient_popup_window(
            phys_anchor_x: i32,
            phys_anchor_y: i32,
            phys_visual_w: i32,
            phys_visual_h: i32,
            phys_shadow_margin: i32,
        ) {
            let _pool = AutoreleasePool::new();
            let Some(work) = Self::monitor_work_area_at(phys_anchor_x, phys_anchor_y)
                .or_else(Self::cursor_monitor_work_area)
            else {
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
                        MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
                    );
                    apply_fit_to_card_native_surface(win, 12.0);
                    set_window_bounds_phys(win, x, y, phys_visual_w, phys_visual_h);
                    msg_void0(win, sel(c"invalidateShadow"));
                    msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
                }
            }
        }

        fn configure_pin_sticker_window() {
            let _pool = AutoreleasePool::new();
            // SAFETY: Marks the newly active pin-sticker `NSWindow` as floating across all Spaces.
            unsafe {
                capture_active_window_for_role(WindowRole::PinSticker);
                if let Some(win) = resolve_role_window(WindowRole::PinSticker) {
                    msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL);
                    msg_void1_usize(
                        win,
                        sel(c"setCollectionBehavior:"),
                        MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
                    );
                }
            }
        }

        fn begin_native_window_drag() {
            let _pool = AutoreleasePool::new();
            // SAFETY: Starts an AppKit window drag using the current mouse event when available.
            unsafe {
                let app = shared_application();
                let event = msg_ptr0(app, sel(c"currentEvent"));
                if let Some(win) = resolve_role_window(WindowRole::Main)
                    && !event.is_null()
                {
                    msg_void1_ptr(win, sel(c"performWindowDragWithEvent:"), event);
                }
            }
        }

        fn begin_native_window_resize(edge: WindowResizeEdge) {
            let _ = edge;
        }

        fn own_window_visual_rect() -> Option<ScreenRect> {
            let _pool = AutoreleasePool::new();
            // SAFETY: Queries validated main `NSWindow` frame mapped via `CocoaMultiDisplaySpace`.
            unsafe {
                let win = resolve_role_window(WindowRole::Main)?;
                Some(window_visual_rect_phys(win))
            }
        }

        fn own_window_visual_origin() -> Option<ScreenPoint> {
            Self::own_window_visual_rect().map(|(l, t, _, _)| (l, t))
        }

        fn move_own_window_visual_to(phys_visual_x: i32, phys_visual_y: i32) -> bool {
            let _pool = AutoreleasePool::new();
            // SAFETY: Translates main `NSWindow` while preserving its current physical size.
            unsafe {
                let Some(win) = resolve_role_window(WindowRole::Main) else {
                    return false;
                };
                let (l, t, r, b) = window_visual_rect_phys(win);
                set_window_bounds_phys(
                    win,
                    phys_visual_x,
                    phys_visual_y,
                    (r - l).max(24),
                    (b - t).max(24),
                );
                true
            }
        }

        fn apply_own_window_visual_bounds(
            phys_vis_x: i32,
            phys_vis_y: i32,
            phys_vis_w: i32,
            phys_vis_h: i32,
            topmost: Option<bool>,
        ) -> bool {
            if let Some(top) = topmost {
                Self::set_own_window_topmost(top);
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Atomically repositions and resizes the main `NSWindow`.
            unsafe {
                let Some(win) = resolve_role_window(WindowRole::Main) else {
                    return false;
                };
                set_window_bounds_phys(win, phys_vis_x, phys_vis_y, phys_vis_w, phys_vis_h);
                true
            }
        }

        fn predict_clamped_visual_origin(
            phys_visual_width: i32,
            phys_visual_height: i32,
            preferred_visual_origin: Option<ScreenPoint>,
            phys_edge_margin: i32,
        ) -> Option<ScreenPoint> {
            let preferred = preferred_visual_origin.or_else(Self::own_window_visual_origin)?;
            let work = Self::monitor_work_area_at(preferred.0, preferred.1)
                .or_else(Self::own_window_monitor_work_area)
                .or_else(Self::cursor_monitor_work_area)?;
            Some(clamp_origin_in_work_area(
                work,
                phys_visual_width,
                phys_visual_height,
                preferred,
                phys_edge_margin,
            ))
        }

        fn resize_own_window_clamped(
            phys_visual_width: i32,
            phys_visual_height: i32,
            preferred_visual_origin: Option<ScreenPoint>,
            phys_edge_margin: i32,
        ) -> Option<ScreenPoint> {
            let origin = Self::predict_clamped_visual_origin(
                phys_visual_width,
                phys_visual_height,
                preferred_visual_origin,
                phys_edge_margin,
            )?;
            if Self::apply_own_window_visual_bounds(
                origin.0,
                origin.1,
                phys_visual_width,
                phys_visual_height,
                None,
            ) {
                Some(origin)
            } else {
                None
            }
        }

        fn flush_own_window_paint() {}

        fn begin_atomic_window_transition(
            phys_vis_x: i32,
            phys_vis_y: i32,
            phys_vis_w: i32,
            phys_vis_h: i32,
            flush_before_capture: bool,
        ) -> bool {
            let _ = (
                phys_vis_x,
                phys_vis_y,
                phys_vis_w,
                phys_vis_h,
                flush_before_capture,
            );
            false
        }

        fn finish_atomic_window_transition(wait_vsync: bool) {
            let _ = wait_vsync;
        }

        fn position_hover_preview_popup(placement: HoverPopupPlacement) -> bool {
            let Some(main_rect) = Self::own_window_visual_rect() else {
                return true;
            };
            let work = Self::own_window_monitor_work_area().unwrap_or((0, 0, 1920, 1080));
            let (_, on_left, card_rect) = compute_hover_popup_layout(main_rect, work, placement);
            if let Ok(mut guard) = HOVER_CARD_RECT_PHYS.lock() {
                *guard = Some(card_rect);
            }
            let card_w = (card_rect.2 - card_rect.0).max(24);
            let card_h = (card_rect.3 - card_rect.1).max(24);
            let (_, display_space) = snapshot_display_space();
            let fallback_scale = display_space
                .scale_for_point_phys(card_rect.0 + card_w / 2, card_rect.1 + card_h / 2);
            let _pool = AutoreleasePool::new();
            // SAFETY: Fits the hover preview `NSWindow` tightly to `card_rect` with clipped
            // rounded corners, recomputes native WindowServer drop shadow via `invalidateShadow`,
            // and orders the window front without stealing main-panel focus.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::HoverPreview) {
                    msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL + 1);
                    apply_collection_behavior_to_nswindow(win, true);
                    let scale = window_backing_scale(win, fallback_scale);
                    let radius_pt = logical_corner_radius(placement.phys_card_radius, scale);
                    apply_fit_to_card_native_surface(win, radius_pt);
                    set_window_bounds_phys(win, card_rect.0, card_rect.1, card_w, card_h);
                    msg_void0(win, sel(c"invalidateShadow"));
                    msg_void0(win, sel(c"orderFrontRegardless"));
                }
            }
            on_left
        }

        fn hide_hover_preview_popup() {
            Self::restore_main_window_focus_from_hover_preview();
            if let Ok(mut guard) = HOVER_CARD_RECT_PHYS.lock() {
                *guard = None;
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Switches cached hover preview `NSWindow` to hidden-state MoveToActiveSpace
            // behavior and orders it out without destroying it.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::HoverPreview) {
                    apply_collection_behavior_to_nswindow(win, false);
                    msg_void1_ptr(win, sel(c"orderOut:"), null_mut());
                }
            }
        }

        fn activate_hover_preview_popup() {
            if !Self::is_own_process_foreground() {
                return;
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Makes the visible hover preview `NSWindow` key in-place for immediate selection.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::HoverPreview)
                    && msg_bool0(win, sel(c"isVisible"))
                {
                    msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
                }
            }
        }

        fn restore_main_window_focus_from_hover_preview() {
            let _pool = AutoreleasePool::new();
            // SAFETY: Returns key status to the main `NSWindow` only when hover preview holds it.
            unsafe {
                let app = shared_application();
                let key = msg_ptr0(app, sel(c"keyWindow"));
                let preview = WINDOW_ROLES.get(WindowRole::HoverPreview) as *mut c_void;
                if !preview.is_null()
                    && key == preview
                    && let Some(main) = resolve_role_window(WindowRole::Main)
                    && msg_bool0(main, sel(c"isVisible"))
                {
                    msg_void1_ptr(main, sel(c"makeKeyAndOrderFront:"), null_mut());
                }
            }
        }

        fn is_cursor_over_own_window() -> Option<bool> {
            let rect = Self::own_window_visual_rect()?;
            let (cx, cy) = Self::cursor_screen_pos()?;
            Some(point_in_rect(rect, cx, cy))
        }

        fn is_cursor_over_hover_preview() -> Option<bool> {
            let (cx, cy) = Self::cursor_screen_pos()?;
            let cached_card = HOVER_CARD_RECT_PHYS.lock().ok().and_then(|g| *g);
            if let Some(rect) = cached_card {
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_protection_maps_to_nswindow_sharing_types() {
        assert_eq!(
            sharing_type_for_capture_protection(true),
            NS_WINDOW_SHARING_NONE
        );
        assert_eq!(
            sharing_type_for_capture_protection(false),
            NS_WINDOW_SHARING_READ_ONLY
        );
    }

    #[test]
    fn logical_corner_radius_converts_retina_and_handles_invalid_scale() {
        assert_eq!(logical_corner_radius(24, 2.0), 12.0);
        assert_eq!(logical_corner_radius(12, 1.0), 12.0);
        assert_eq!(logical_corner_radius(12, 0.0), 12.0);
        assert_eq!(logical_corner_radius(-8, 2.0), 0.0);
    }

    #[test]
    fn space_collection_behavior_toggles_cleanly_between_hidden_and_visible_states() {
        let hidden = main_window_collection_behavior(false);
        let visible = main_window_collection_behavior(true);

        assert_eq!(hidden, MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR);
        assert_eq!(visible, MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR);
        assert_ne!(hidden, visible);

        // Hidden state: STATIONARY | MOVE_TO_ACTIVE_SPACE | FULL_SCREEN_AUXILIARY (never CAN_JOIN_ALL_SPACES).
        assert_ne!(hidden & NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY, 0);
        assert_ne!(
            hidden & NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE,
            0
        );
        assert_ne!(
            hidden & NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY,
            0
        );
        assert_eq!(
            hidden & NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES,
            0,
            "AppKit forbids combining MoveToActiveSpace with CanJoinAllSpaces"
        );

        // Visible state: STATIONARY | CAN_JOIN_ALL_SPACES | FULL_SCREEN_AUXILIARY (never MOVE_TO_ACTIVE_SPACE).
        assert_ne!(visible & NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY, 0);
        assert_ne!(
            visible & NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES,
            0
        );
        assert_ne!(
            visible & NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY,
            0
        );
        assert_eq!(
            visible & NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE,
            0,
            "AppKit forbids combining CanJoinAllSpaces with MoveToActiveSpace"
        );
    }
}
