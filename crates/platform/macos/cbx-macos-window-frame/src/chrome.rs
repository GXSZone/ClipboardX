//! Native AppKit `NSWindow` borderless chrome, translucent vibrancy/corner radius configuration,
//! `NSStatusWindowLevel` fullscreen Spaces z-order, capture protection, and clamped geometry.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_frame::{WindowResizeBounds, clamp_rect_to_work_area};

use crate::cocoa_space::{
    CocoaMultiDisplaySpace, CocoaScreenMetrics, cocoa_rect_to_top_left, sanitize_backing_scale,
    top_left_to_cocoa_origin,
};
use crate::objc::{
    AutoreleasePool, CGDisplayBounds, CGMainDisplayID, CgPoint, CgRect, CgSize, cls,
    ensure_accessory_activation_policy, msg_bool0, msg_bool1_ptr, msg_f64_0, msg_ptr0,
    msg_ptr1_usize, msg_rect0, msg_usize0, msg_void_set_frame, msg_void0, msg_void1_bool,
    msg_void1_f64, msg_void1_isize, msg_void1_ptr, msg_void1_size, msg_void1_usize, sel,
    shared_application,
};
use crate::{
    NS_NORMAL_WINDOW_LEVEL, NS_STATUS_WINDOW_LEVEL, NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW,
    NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW, NS_VISUAL_EFFECT_STATE_ACTIVE,
    main_window_collection_behavior, sharing_type_for_capture_protection,
};

fn primary_display_height_pts() -> f64 {
    // SAFETY: `CGMainDisplayID` and `CGDisplayBounds` are read-only CoreGraphics queries.
    let bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    if bounds.size.height > 1.0 {
        bounds.size.height
    } else {
        1080.0
    }
}

fn snapshot_display_space() -> (f64, CocoaMultiDisplaySpace) {
    let _pool = AutoreleasePool::new();
    let mut primary_h = primary_display_height_pts();
    let mut raw_screens = Vec::new();

    // SAFETY: Enumerates `[NSScreen screens]` and reads frame, visibleFrame, and backingScaleFactor.
    unsafe {
        let screens = msg_ptr0(cls(c"NSScreen"), sel(c"screens"));
        let count = msg_usize0(screens, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let frame_sel = sel(c"frame");
        let vis_sel = sel(c"visibleFrame");
        let scale_sel = sel(c"backingScaleFactor");

        if count > 0 {
            let first = msg_ptr1_usize(screens, obj_at, 0);
            if !first.is_null() {
                let first_frame = msg_rect0(first, frame_sel);
                if first_frame.size.height > 1.0 {
                    primary_h = first_frame.size.height;
                }
            }
        }

        for i in 0..count {
            let scr = msg_ptr1_usize(screens, obj_at, i);
            if scr.is_null() {
                continue;
            }
            let frame = msg_rect0(scr, frame_sel);
            if frame.size.width <= 1.0 || frame.size.height <= 1.0 {
                continue;
            }
            let vf = msg_rect0(scr, vis_sel);
            let visible = if vf.size.width > 1.0 && vf.size.height > 1.0 {
                vf
            } else {
                frame
            };
            let scale = sanitize_backing_scale(msg_f64_0(scr, scale_sel));
            raw_screens.push(CocoaScreenMetrics::from_cocoa_frames(
                primary_h,
                (
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                ),
                (
                    visible.origin.x,
                    visible.origin.y,
                    visible.size.width,
                    visible.size.height,
                ),
                scale,
            ));
        }
    }

    (primary_h, CocoaMultiDisplaySpace::new(&raw_screens))
}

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

unsafe fn resolve_window(
    explicit: Option<NativeWindowHandle>,
    cached: &AtomicUsize,
) -> Option<*mut c_void> {
    if let Some(h) = explicit {
        let ptr = h.raw() as *mut c_void;
        // SAFETY: Validates explicit handle is a live `NSWindow*` in `[NSApp windows]`.
        if unsafe { is_nswindow_live(ptr) } {
            cached.store(h.raw(), Ordering::Release);
            return Some(ptr);
        }
    }
    let raw = cached.load(Ordering::Acquire);
    if raw != 0 {
        let ptr = raw as *mut c_void;
        // SAFETY: Validates cached pointer is still present in `[NSApp windows]`.
        if unsafe { is_nswindow_live(ptr) } {
            return Some(ptr);
        }
    }
    // SAFETY: Falls back to `[NSApp keyWindow]`, `[NSApp mainWindow]`, or first visible window.
    unsafe {
        let app = shared_application();
        let key = msg_ptr0(app, sel(c"keyWindow"));
        if !key.is_null() {
            cached.store(key as usize, Ordering::Release);
            return Some(key);
        }
        let main = msg_ptr0(app, sel(c"mainWindow"));
        if !main.is_null() {
            cached.store(main as usize, Ordering::Release);
            return Some(main);
        }
        let windows = msg_ptr0(app, sel(c"windows"));
        let count = msg_usize0(windows, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let is_visible = sel(c"isVisible");
        for i in 0..count {
            let win = msg_ptr1_usize(windows, obj_at, i);
            if !win.is_null() && msg_bool0(win, is_visible) {
                cached.store(win as usize, Ordering::Release);
                return Some(win);
            }
        }
        None
    }
}

unsafe fn apply_sharing_type(win: *mut c_void, enabled: bool) {
    if win.is_null() {
        return;
    }
    // SAFETY: `win` is a verified live `NSWindow*`; `setSharingType:` takes `NSWindowSharingType`.
    unsafe {
        msg_void1_usize(
            win,
            sel(c"setSharingType:"),
            sharing_type_for_capture_protection(enabled),
        );
    }
}

unsafe fn apply_collection_behavior(win: *mut c_void, visible: bool) {
    if win.is_null() {
        return;
    }
    // SAFETY: `win` is a verified live `NSWindow*`; `setCollectionBehavior:` accepts valid flags.
    unsafe {
        msg_void1_usize(
            win,
            sel(c"setCollectionBehavior:"),
            main_window_collection_behavior(visible),
        );
    }
}

unsafe fn preserve_capture_protection(win: *mut c_void, desired_protection: &AtomicBool) {
    if desired_protection.load(Ordering::Acquire) {
        // SAFETY: `win` is a verified live `NSWindow*`.
        unsafe {
            apply_sharing_type(win, true);
        }
    }
}

/// Applies borderless transparency, CoreAnimation rounded corners, and `NSVisualEffectView`
/// material configuration when a visual-effect surface is hosted inside `win.contentView`.
unsafe fn configure_borderless_appearance(win: *mut c_void, phys_corner_radius: i32) {
    // SAFETY: `win` is a verified live `NSWindow*`.
    unsafe {
        msg_void1_bool(win, sel(c"setOpaque:"), false);
        msg_void1_bool(win, sel(c"setHasShadow:"), true);
        let clear = msg_ptr0(cls(c"NSColor"), sel(c"clearColor"));
        if !clear.is_null() {
            msg_void1_ptr(win, sel(c"setBackgroundColor:"), clear);
        }

        let content_view = msg_ptr0(win, sel(c"contentView"));
        if content_view.is_null() {
            return;
        }
        let scale = sanitize_backing_scale(msg_f64_0(win, sel(c"backingScaleFactor")));
        if phys_corner_radius > 0 {
            msg_void1_bool(content_view, sel(c"setWantsLayer:"), true);
            let layer = msg_ptr0(content_view, sel(c"layer"));
            if !layer.is_null() {
                let logical_radius = f64::from(phys_corner_radius) / scale;
                msg_void1_f64(layer, sel(c"setCornerRadius:"), logical_radius);
                msg_void1_bool(layer, sel(c"setMasksToBounds:"), true);
            }
        }

        // Synchronize `NSVisualEffectView` material/state when the host view or an immediate
        // subview provides macOS vibrancy/Liquid Glass backing.
        let vfx_cls = cls(c"NSVisualEffectView");
        if !vfx_cls.is_null() {
            let is_kind_sel = sel(c"isKindOfClass:");
            let configure_vfx = |view: *mut c_void| {
                msg_void1_isize(
                    view,
                    sel(c"setMaterial:"),
                    NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW,
                );
                msg_void1_isize(
                    view,
                    sel(c"setBlendingMode:"),
                    NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW,
                );
                msg_void1_isize(view, sel(c"setState:"), NS_VISUAL_EFFECT_STATE_ACTIVE);
            };
            if msg_bool1_ptr(content_view, is_kind_sel, vfx_cls) {
                configure_vfx(content_view);
            } else {
                let subviews = msg_ptr0(content_view, sel(c"subviews"));
                let count = msg_usize0(subviews, sel(c"count"));
                let obj_at = sel(c"objectAtIndex:");
                for i in 0..count {
                    let sub = msg_ptr1_usize(subviews, obj_at, i);
                    if !sub.is_null() && msg_bool1_ptr(sub, is_kind_sel, vfx_cls) {
                        configure_vfx(sub);
                    }
                }
            }
        }
    }
}

fn cocoa_frame_to_phys_rect(frame: CgRect) -> PhysicalRect {
    let (primary_h, space) = snapshot_display_space();
    let rect_pts = cocoa_rect_to_top_left(
        primary_h,
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    );
    space.rect_pts_to_phys(rect_pts).unwrap_or(rect_pts)
}

fn phys_rect_to_cocoa_frame(rect: PhysicalRect) -> CgRect {
    let (primary_h, space) = snapshot_display_space();
    let safe_rect = PhysicalRect::new(rect.x, rect.y, rect.width.max(24), rect.height.max(24));
    if let Some((cx, cy, cw, ch)) = space.rect_phys_to_cocoa_frame(primary_h, safe_rect) {
        return CgRect {
            origin: CgPoint { x: cx, y: cy },
            size: CgSize {
                width: cw.max(24.0),
                height: ch.max(24.0),
            },
        };
    }
    let (cx, cy) = top_left_to_cocoa_origin(primary_h, safe_rect.x, safe_rect.y, safe_rect.height);
    CgRect {
        origin: CgPoint { x: cx, y: cy },
        size: CgSize {
            width: f64::from(safe_rect.width),
            height: f64::from(safe_rect.height),
        },
    }
}

pub(crate) fn hide_from_taskbar() {
    let _pool = AutoreleasePool::new();
    // SAFETY: Keeps ClipboardX in `NSApplicationActivationPolicyAccessory` (menu-bar only).
    unsafe {
        ensure_accessory_activation_policy();
    }
}

pub(crate) fn remember_main_window(
    cached: &AtomicUsize,
    desired_protection: &AtomicBool,
) -> Option<NativeWindowHandle> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Enforces Accessory activation policy and registers the live main `NSWindow*`.
    unsafe {
        ensure_accessory_activation_policy();
        let win = resolve_window(None, cached)?;
        preserve_capture_protection(win, desired_protection);
        NativeWindowHandle::new(win as usize)
    }
}

pub(crate) fn reset_main_window(cached: &AtomicUsize, desired_protection: &AtomicBool) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Switches any still-live main `NSWindow` to hidden-state MoveToActiveSpace behavior
    // before clearing the cached pointer, preserving capture protection and Accessory policy.
    unsafe {
        let raw = cached.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let win = raw as *mut c_void;
            if is_nswindow_live(win) {
                apply_collection_behavior(win, false);
                preserve_capture_protection(win, desired_protection);
            }
        }
        ensure_accessory_activation_policy();
    }
}

pub(crate) fn configure_shadow_frame(
    cached: &AtomicUsize,
    desired_protection: &AtomicBool,
    handle: Option<NativeWindowHandle>,
    phys_corner_radius: i32,
) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Preserves Accessory policy, configures borderless rounded appearance, applies
    // visible multi-Space collection behavior, and preserves capture protection.
    unsafe {
        ensure_accessory_activation_policy();
        if let Some(win) = resolve_window(handle, cached) {
            configure_borderless_appearance(win, phys_corner_radius);
            apply_collection_behavior(win, true);
            preserve_capture_protection(win, desired_protection);
        }
    }
}

pub(crate) fn set_topmost(
    cached: &AtomicUsize,
    desired_protection: &AtomicBool,
    handle: Option<NativeWindowHandle>,
    topmost: bool,
) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Updates `NSWindow` level (`NSStatusWindowLevel` vs `NSNormalWindowLevel`) and
    // fullscreen auxiliary multi-Space collection behavior without stealing focus.
    unsafe {
        if let Some(win) = resolve_window(handle, cached) {
            let level = if topmost {
                NS_STATUS_WINDOW_LEVEL
            } else {
                NS_NORMAL_WINDOW_LEVEL
            };
            msg_void1_isize(win, sel(c"setLevel:"), level);
            apply_collection_behavior(win, true);
            preserve_capture_protection(win, desired_protection);
        }
    }
}

pub(crate) fn set_capture_protection(
    cached: &AtomicUsize,
    desired_protection: &AtomicBool,
    handle: Option<NativeWindowHandle>,
    enabled: bool,
) -> bool {
    desired_protection.store(enabled, Ordering::Release);
    let _pool = AutoreleasePool::new();
    // SAFETY: Applies `setSharingType:` (`NSWindowSharingNone` / `NSWindowSharingReadOnly`).
    unsafe {
        let Some(win) = resolve_window(handle, cached) else {
            return false;
        };
        apply_sharing_type(win, enabled);
        true
    }
}

pub(crate) fn set_resize_bounds(cached: &AtomicUsize, bounds: WindowResizeBounds) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Converts physical bounds using window `backingScaleFactor` and applies min/max size.
    unsafe {
        let Some(win) = resolve_window(None, cached) else {
            return;
        };
        let scale = sanitize_backing_scale(msg_f64_0(win, sel(c"backingScaleFactor")));
        if bounds.min_width > 0 && bounds.min_height > 0 {
            msg_void1_size(
                win,
                sel(c"setMinSize:"),
                CgSize {
                    width: (f64::from(bounds.min_width) / scale).max(24.0),
                    height: (f64::from(bounds.min_height) / scale).max(24.0),
                },
            );
        }
        if bounds.max_width > 0 && bounds.max_height > 0 {
            msg_void1_size(
                win,
                sel(c"setMaxSize:"),
                CgSize {
                    width: (f64::from(bounds.max_width) / scale).max(24.0),
                    height: (f64::from(bounds.max_height) / scale).max(24.0),
                },
            );
        }
    }
}

pub(crate) fn begin_native_drag(cached: &AtomicUsize) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Starts an AppKit window drag using `[NSApp currentEvent]` when available.
    unsafe {
        let app = shared_application();
        let event = msg_ptr0(app, sel(c"currentEvent"));
        if let Some(win) = resolve_window(None, cached)
            && !event.is_null()
        {
            msg_void1_ptr(win, sel(c"performWindowDragWithEvent:"), event);
        }
    }
}

pub(crate) fn visual_rect(cached: &AtomicUsize) -> Option<PhysicalRect> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries validated main `NSWindow` frame and maps it to physical screen pixels.
    unsafe {
        let win = resolve_window(None, cached)?;
        let frame = msg_rect0(win, sel(c"frame"));
        Some(cocoa_frame_to_phys_rect(frame))
    }
}

pub(crate) fn move_visual_to(cached: &AtomicUsize, x: i32, y: i32) -> bool {
    let _pool = AutoreleasePool::new();
    // SAFETY: Moves main `NSWindow` while keeping its current physical size.
    unsafe {
        let Some(win) = resolve_window(None, cached) else {
            return false;
        };
        let cur = cocoa_frame_to_phys_rect(msg_rect0(win, sel(c"frame")));
        let frame = phys_rect_to_cocoa_frame(PhysicalRect::new(
            x,
            y,
            cur.width.max(24),
            cur.height.max(24),
        ));
        msg_void_set_frame(win, frame, true, false);
        true
    }
}

pub(crate) fn apply_visual_bounds(
    cached: &AtomicUsize,
    desired_protection: &AtomicBool,
    rect: PhysicalRect,
    topmost: Option<bool>,
) -> bool {
    if let Some(top) = topmost {
        set_topmost(cached, desired_protection, None, top);
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Atomically updates the live `NSWindow` frame without stealing focus.
    unsafe {
        let Some(win) = resolve_window(None, cached) else {
            return false;
        };
        let frame = phys_rect_to_cocoa_frame(rect);
        msg_void_set_frame(win, frame, true, false);
        true
    }
}

pub(crate) fn resize_clamped(
    cached: &AtomicUsize,
    desired_protection: &AtomicBool,
    width: i32,
    height: i32,
    preferred_origin: Option<PhysicalPoint>,
    edge_margin: i32,
) -> Option<PhysicalPoint> {
    let origin = preferred_origin
        .or_else(|| visual_rect(cached).map(|r| PhysicalPoint { x: r.x, y: r.y }))?;
    let (_, space) = snapshot_display_space();
    let work = space
        .work_area_at_phys(origin.x, origin.y)
        .unwrap_or_else(|| PhysicalRect::new(0, 0, 1920, 1080));
    let clamped = clamp_rect_to_work_area(
        PhysicalRect::new(origin.x, origin.y, width, height),
        work,
        edge_margin,
    );
    if apply_visual_bounds(
        cached,
        desired_protection,
        PhysicalRect::new(clamped.x, clamped.y, width, height),
        None,
    ) {
        Some(clamped)
    } else {
        tracing::debug!("resize_clamped could not locate a live main NSWindow");
        None
    }
}

pub(crate) fn flush_paint(cached: &AtomicUsize) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Triggers immediate AppKit display pass on the live main `NSWindow`.
    unsafe {
        if let Some(win) = resolve_window(None, cached) {
            msg_void0(win, sel(c"displayIfNeeded"));
        }
    }
}
