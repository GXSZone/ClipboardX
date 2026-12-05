//! macOS AppKit auxiliary window role hosts (HoverPreview, TrayMenu, PinSticker),
//! main-panel foregrounding with host saving, cursor hit-testing, and event-driven
//! outside-click / focus-resignation notifications.

use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

use cbx_model::{ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_focus::{
    HoverPopupPlacement, OutsideClickCallback, SubscriptionGuard, WindowRole,
};

use crate::focus_ax::{capture_foreground_window, is_own_process_foreground};
use crate::layout::{
    WindowRoleRegistry, compute_hover_popup_layout, compute_transient_popup_origin,
    logical_corner_radius, point_in_rect,
};
use crate::objc::{
    AutoreleasePool, CGDisplayBounds, CGEventCreate, CGEventGetLocation, CGMainDisplayID, CfGuard,
    CgPoint, CgRect, CgSize, MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR,
    MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR, NS_FLOATING_WINDOW_LEVEL, NS_NORMAL_WINDOW_LEVEL,
    NS_STATUS_WINDOW_LEVEL, class_addMethod, cls, ensure_accessory_activation_policy, msg_bool0,
    msg_f64_0, msg_ptr0, msg_ptr1_usize, msg_rect0, msg_usize0, msg_void_set_frame, msg_void0,
    msg_void1_bool, msg_void1_f64, msg_void1_isize, msg_void1_ptr, msg_void1_usize, msg_void4_ptr,
    nsstring_from_str, objc_allocateClassPair, objc_registerClassPair, sel, shared_application,
    shared_workspace,
};

type OutsideCallbackMap = Mutex<HashMap<usize, Arc<dyn Fn() + Send + Sync>>>;

static OUTSIDE_CALLBACKS: OnceLock<OutsideCallbackMap> = OnceLock::new();

fn outside_registry() -> &'static OutsideCallbackMap {
    OUTSIDE_CALLBACKS.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe extern "C" fn handle_focus_resigned(
    this: *mut c_void,
    _cmd: *mut c_void,
    _notification: *mut c_void,
) {
    let key = this as usize;
    let cb = outside_registry()
        .lock()
        .ok()
        .and_then(|map| map.get(&key).cloned());
    if let Some(callback) = cb {
        callback();
    }
}

unsafe extern "C" fn handle_workspace_app_activated(
    this: *mut c_void,
    _cmd: *mut c_void,
    _notification: *mut c_void,
) {
    if is_own_process_foreground() {
        return;
    }
    let key = this as usize;
    let cb = outside_registry()
        .lock()
        .ok()
        .and_then(|map| map.get(&key).cloned());
    if let Some(callback) = cb {
        callback();
    }
}

fn observer_class() -> *mut c_void {
    static CLASS_ADDR: OnceLock<usize> = OnceLock::new();
    let addr = *CLASS_ADDR.get_or_init(|| {
        // SAFETY: Registers a lightweight `NSObject` observer subclass once for process lifetime.
        unsafe {
            let existing = cls(c"ClipboardXFocusOutsideObserver");
            if !existing.is_null() {
                return existing as usize;
            }
            let nsobject = cls(c"NSObject");
            if nsobject.is_null() {
                return 0;
            }
            let pair =
                objc_allocateClassPair(nsobject, c"ClipboardXFocusOutsideObserver".as_ptr(), 0);
            if pair.is_null() {
                return 0;
            }
            let _ = class_addMethod(
                pair,
                sel(c"handleResignActive:"),
                handle_focus_resigned as *const c_void,
                c"v@:@".as_ptr(),
            );
            let _ = class_addMethod(
                pair,
                sel(c"handleExternalActivate:"),
                handle_workspace_app_activated as *const c_void,
                c"v@:@".as_ptr(),
            );
            objc_registerClassPair(pair);
            pair as usize
        }
    });
    addr as *mut c_void
}

unsafe fn is_nswindow_live(ptr: *mut c_void) -> bool {
    if ptr.is_null() {
        return false;
    }
    // SAFETY: Verifies `ptr` exists inside `[NSApp windows]`.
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

fn primary_display_metrics() -> (f64, f64, PhysicalRect) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Reads primary display dimensions and visible work area from `NSScreen` / `CGDisplayBounds`.
    unsafe {
        let bounds = CGDisplayBounds(CGMainDisplayID());
        let mut primary_h = if bounds.size.height > 1.0 {
            bounds.size.height
        } else {
            1080.0
        };
        let mut scale = 1.0;
        let mut work = PhysicalRect::new(
            0,
            0,
            bounds.size.width.max(640.0).round() as i32,
            primary_h.round() as i32,
        );
        let screens = msg_ptr0(cls(c"NSScreen"), sel(c"screens"));
        let count = msg_usize0(screens, sel(c"count"));
        if count > 0 {
            let first = msg_ptr1_usize(screens, sel(c"objectAtIndex:"), 0);
            if !first.is_null() {
                let frame = msg_rect0(first, sel(c"frame"));
                if frame.size.height > 1.0 {
                    primary_h = frame.size.height;
                }
                let raw_scale = msg_f64_0(first, sel(c"backingScaleFactor"));
                if raw_scale.is_finite() && (0.5..=8.0).contains(&raw_scale) {
                    scale = raw_scale;
                }
                let vf = msg_rect0(first, sel(c"visibleFrame"));
                if vf.size.width > 1.0 && vf.size.height > 1.0 {
                    let top = primary_h - (vf.origin.y + vf.size.height);
                    work = PhysicalRect::new(
                        (vf.origin.x * scale).round() as i32,
                        (top * scale).round() as i32,
                        (vf.size.width * scale).round() as i32,
                        (vf.size.height * scale).round() as i32,
                    );
                }
            }
        }
        (primary_h, scale, work)
    }
}

fn window_rect_phys(win: *mut c_void) -> PhysicalRect {
    let (primary_h, default_scale, _) = primary_display_metrics();
    // SAFETY: Caller verified `win` is a live `NSWindow*`.
    let (frame, scale) = unsafe {
        let frame = msg_rect0(win, sel(c"frame"));
        let raw_scale = msg_f64_0(win, sel(c"backingScaleFactor"));
        let scale = if raw_scale.is_finite() && (0.5..=8.0).contains(&raw_scale) {
            raw_scale
        } else {
            default_scale
        };
        (frame, scale)
    };
    let top_pts = primary_h - (frame.origin.y + frame.size.height);
    PhysicalRect::new(
        (frame.origin.x * scale).round() as i32,
        (top_pts * scale).round() as i32,
        (frame.size.width * scale).round().max(1.0) as i32,
        (frame.size.height * scale).round().max(1.0) as i32,
    )
}

unsafe fn set_window_rect_phys(win: *mut c_void, rect: PhysicalRect) {
    let (primary_h, default_scale, _) = primary_display_metrics();
    // SAFETY: Caller verified `win` is a live `NSWindow*`.
    unsafe {
        let raw_scale = msg_f64_0(win, sel(c"backingScaleFactor"));
        let scale = if raw_scale.is_finite() && (0.5..=8.0).contains(&raw_scale) {
            raw_scale
        } else {
            default_scale
        };
        let pt_x = f64::from(rect.x) / scale;
        let pt_y = f64::from(rect.y) / scale;
        let pt_w = (f64::from(rect.width.max(24)) / scale).max(24.0);
        let pt_h = (f64::from(rect.height.max(24)) / scale).max(24.0);
        let cocoa_frame = CgRect {
            origin: CgPoint {
                x: pt_x,
                y: primary_h - (pt_y + pt_h),
            },
            size: CgSize {
                width: pt_w,
                height: pt_h,
            },
        };
        msg_void_set_frame(win, cocoa_frame, true, false);
    }
}

fn cursor_screen_pos_phys() -> Option<PhysicalPoint> {
    // SAFETY: Creates a transient `CGEventRef` holding current cursor coordinates.
    let ev = unsafe { CGEventCreate(null()) };
    // SAFETY: `ev` is newly created under the CoreFoundation Create Rule.
    let guard = unsafe { CfGuard::from_owned(ev.cast()) }?;
    // SAFETY: `guard` holds a valid live `CGEventRef`.
    let loc = unsafe { CGEventGetLocation(guard.as_ptr()) };
    let (_, scale, _) = primary_display_metrics();
    Some(PhysicalPoint {
        x: (loc.x * scale).round() as i32,
        y: (loc.y * scale).round() as i32,
    })
}

unsafe fn resolve_role_window(roles: &WindowRoleRegistry, role: WindowRole) -> Option<*mut c_void> {
    let cached = roles.get(role) as *mut c_void;
    // SAFETY: Checks whether the cached `NSWindow*` is still present in `[NSApp windows]`.
    if !cached.is_null() && unsafe { is_nswindow_live(cached) } {
        return Some(cached);
    }
    if role != WindowRole::MainPanel {
        return None;
    }
    // SAFETY: Falls back to key or first visible unreserved window for `MainPanel`.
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
        let is_vis = sel(c"isVisible");
        for i in 0..count {
            let win = msg_ptr1_usize(windows, obj_at, i);
            if !win.is_null()
                && !roles.is_reserved_for_other_role(win as usize, role)
                && msg_bool0(win, is_vis)
            {
                roles.register(role, win as usize);
                return Some(win);
            }
        }
        None
    }
}

pub(crate) fn register_window_role(
    roles: &WindowRoleRegistry,
    role: WindowRole,
) -> Option<NativeWindowHandle> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Captures key or most recently added visible unreserved `NSWindow*`.
    unsafe {
        let app = shared_application();
        let key = msg_ptr0(app, sel(c"keyWindow"));
        let chosen = if !key.is_null() && !roles.is_reserved_for_other_role(key as usize, role) {
            Some(key)
        } else {
            let windows = msg_ptr0(app, sel(c"windows"));
            let count = msg_usize0(windows, sel(c"count"));
            let obj_at = sel(c"objectAtIndex:");
            let is_vis = sel(c"isVisible");
            let mut found = None;
            for i in (0..count).rev() {
                let win = msg_ptr1_usize(windows, obj_at, i);
                if !win.is_null()
                    && !roles.is_reserved_for_other_role(win as usize, role)
                    && msg_bool0(win, is_vis)
                {
                    found = Some(win);
                    break;
                }
            }
            found
        }?;
        if role == WindowRole::PinSticker {
            roles.register_with_liveness(role, chosen as usize, |h| {
                is_nswindow_live(h as *mut c_void)
            });
        } else {
            roles.register(role, chosen as usize);
        }
        NativeWindowHandle::new(chosen as usize)
    }
}

pub(crate) fn bring_main_to_front(
    roles: &WindowRoleRegistry,
    saved_host: &Mutex<Option<ForegroundWindowToken>>,
    bundle_cache: &Mutex<HashMap<i32, String>>,
    keep_topmost: bool,
) {
    // Save the external host before activating ClipboardX so callers can restore it afterward.
    if let Some(host) = capture_foreground_window(bundle_cache)
        && let Ok(mut guard) = saved_host.lock()
    {
        *guard = Some(host);
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Enforces Accessory policy, activates ClipboardX, updates level and collection
    // behavior, and makes the main `NSWindow` key.
    unsafe {
        ensure_accessory_activation_policy();
        let app = shared_application();
        msg_void1_bool(app, sel(c"activateIgnoringOtherApps:"), true);
        if let Some(win) = resolve_role_window(roles, WindowRole::MainPanel) {
            let level = if keep_topmost {
                NS_STATUS_WINDOW_LEVEL
            } else {
                NS_NORMAL_WINDOW_LEVEL
            };
            msg_void1_isize(win, sel(c"setLevel:"), level);
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
            );
            msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

/// Resolves the active backing scale factor of `win`, falling back to `default_scale`.
///
/// # Safety
/// `win` must be a live `NSWindow*` owned by this process on the AppKit main thread.
unsafe fn window_backing_scale(win: *mut c_void, default_scale: f64) -> f64 {
    // SAFETY: Caller guarantees `win` is a live `NSWindow*`.
    let raw = unsafe { msg_f64_0(win, sel(c"backingScaleFactor")) };
    if raw.is_finite() && (0.5..=8.0).contains(&raw) {
        raw
    } else if default_scale.is_finite() && (0.5..=8.0).contains(&default_scale) {
        default_scale
    } else {
        1.0
    }
}

/// Configures a fit-to-card macOS popup `NSWindow` with transparent backing, clipped rounded
/// `CALayer` content view, and native WindowServer outer shadow (no surplus transparent canvas).
///
/// # Safety
/// `win` must be a live `NSWindow*` owned by this process on the AppKit main thread.
unsafe fn apply_fit_to_card_native_surface(win: *mut c_void, corner_radius_pt: f64) {
    // SAFETY: Caller guarantees `win` is a live `NSWindow*`; configures standard AppKit/CoreAnimation
    // transparency, rounded clipping mask, and hardware WindowServer drop shadow.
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

pub(crate) fn configure_tray_popup(
    roles: &WindowRoleRegistry,
    anchor: PhysicalPoint,
    visual_w: i32,
    visual_h: i32,
    shadow_margin: i32,
) {
    let (_, _, work) = primary_display_metrics();
    let origin = compute_transient_popup_origin(anchor, visual_w, visual_h, work, shadow_margin);
    let _pool = AutoreleasePool::new();
    // SAFETY: Positions and raises the registered tray menu `NSWindow`.
    unsafe {
        if let Some(win) = resolve_role_window(roles, WindowRole::TrayMenu) {
            msg_void1_isize(win, sel(c"setLevel:"), NS_STATUS_WINDOW_LEVEL + 1);
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
            );
            apply_fit_to_card_native_surface(win, 12.0);
            set_window_rect_phys(
                win,
                PhysicalRect::new(origin.x, origin.y, visual_w, visual_h),
            );
            msg_void0(win, sel(c"invalidateShadow"));
            msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

pub(crate) fn configure_pin_sticker(roles: &WindowRoleRegistry) {
    let _ = register_window_role(roles, WindowRole::PinSticker);
    let _pool = AutoreleasePool::new();
    // SAFETY: Configures the active pin-sticker `NSWindow` to float across all Spaces.
    unsafe {
        if let Some(win) = resolve_role_window(roles, WindowRole::PinSticker) {
            msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL);
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
            );
        }
    }
}

pub(crate) fn position_hover_popup(
    roles: &WindowRoleRegistry,
    hover_card_rect: &Mutex<Option<PhysicalRect>>,
    placement: HoverPopupPlacement,
) -> bool {
    let (_, default_scale, work) = primary_display_metrics();
    let (rect, on_left) = compute_hover_popup_layout(work, placement);
    if let Ok(mut guard) = hover_card_rect.lock() {
        *guard = Some(rect);
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Fits the hover preview `NSWindow` tightly to the card bounds with clipped rounded
    // corners and recomputes the native WindowServer drop shadow via `invalidateShadow`.
    unsafe {
        if let Some(win) = resolve_role_window(roles, WindowRole::HoverPreview) {
            msg_void1_isize(win, sel(c"setLevel:"), NS_STATUS_WINDOW_LEVEL + 1);
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
            );
            let scale = window_backing_scale(win, default_scale);
            let radius_pt = logical_corner_radius(placement.corner_radius, scale);
            apply_fit_to_card_native_surface(win, radius_pt);
            set_window_rect_phys(win, rect);
            msg_void0(win, sel(c"invalidateShadow"));
            msg_void0(win, sel(c"orderFrontRegardless"));
        }
    }
    on_left
}

pub(crate) fn hide_hover_popup(
    roles: &WindowRoleRegistry,
    hover_card_rect: &Mutex<Option<PhysicalRect>>,
) {
    restore_main_focus_from_hover(roles);
    if let Ok(mut guard) = hover_card_rect.lock() {
        *guard = None;
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Orders out the hover preview `NSWindow` with hidden-state Space behavior.
    unsafe {
        if let Some(win) = resolve_role_window(roles, WindowRole::HoverPreview) {
            msg_void1_usize(
                win,
                sel(c"setCollectionBehavior:"),
                MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR,
            );
            msg_void1_ptr(win, sel(c"orderOut:"), null_mut());
        }
    }
}

pub(crate) fn activate_hover_popup(roles: &WindowRoleRegistry) {
    if !is_own_process_foreground() {
        return;
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Makes the visible hover preview `NSWindow` key for text selection.
    unsafe {
        if let Some(win) = resolve_role_window(roles, WindowRole::HoverPreview)
            && msg_bool0(win, sel(c"isVisible"))
        {
            msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

pub(crate) fn restore_main_focus_from_hover(roles: &WindowRoleRegistry) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Returns key status to the main `NSWindow` only when hover preview currently holds it.
    unsafe {
        let app = shared_application();
        let key = msg_ptr0(app, sel(c"keyWindow"));
        let preview = roles.get(WindowRole::HoverPreview) as *mut c_void;
        if !preview.is_null()
            && key == preview
            && let Some(main) = resolve_role_window(roles, WindowRole::MainPanel)
            && msg_bool0(main, sel(c"isVisible"))
        {
            msg_void1_ptr(main, sel(c"makeKeyAndOrderFront:"), null_mut());
        }
    }
}

pub(crate) fn is_cursor_over_role(
    roles: &WindowRoleRegistry,
    hover_card_rect: &Mutex<Option<PhysicalRect>>,
    role: WindowRole,
) -> Option<bool> {
    let cursor = cursor_screen_pos_phys()?;
    if role == WindowRole::HoverPreview
        && let Some(cached) = hover_card_rect.lock().ok().and_then(|g| *g)
    {
        return Some(point_in_rect(cached, cursor.x, cursor.y));
    }
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries validated `NSWindow` visibility and frame for `role`.
    unsafe {
        let win = resolve_role_window(roles, role)?;
        if !msg_bool0(win, sel(c"isVisible")) {
            return Some(false);
        }
        let rect = window_rect_phys(win);
        Some(point_in_rect(rect, cursor.x, cursor.y))
    }
}

pub(crate) fn subscribe_outside_click(callback: OutsideClickCallback) -> SubscriptionGuard {
    let cls_ptr = observer_class();
    if cls_ptr.is_null() {
        return SubscriptionGuard::noop();
    }
    let _pool = AutoreleasePool::new();
    let shared_cb: Arc<dyn Fn() + Send + Sync> = Arc::from(callback);
    // SAFETY: Allocates a retained Objective-C observer subscribed to app resignation and external
    // app activation notifications, removed deterministically on `SubscriptionGuard::drop`.
    let observer_addr = unsafe {
        let observer = msg_ptr0(msg_ptr0(cls_ptr, sel(c"alloc")), sel(c"init"));
        if observer.is_null() {
            return SubscriptionGuard::noop();
        }
        let addr = observer as usize;
        if let Ok(mut map) = outside_registry().lock() {
            map.insert(addr, shared_cb);
        }
        let default_nc = msg_ptr0(cls(c"NSNotificationCenter"), sel(c"defaultCenter"));
        let resign_name = nsstring_from_str("NSApplicationDidResignActiveNotification");
        let add_sel = sel(c"addObserver:selector:name:object:");
        msg_void4_ptr(
            default_nc,
            add_sel,
            observer,
            sel(c"handleResignActive:"),
            resign_name,
            null_mut(),
        );
        let ws = shared_workspace();
        let ws_nc = msg_ptr0(ws, sel(c"notificationCenter"));
        let activate_name = nsstring_from_str("NSWorkspaceDidActivateApplicationNotification");
        msg_void4_ptr(
            ws_nc,
            add_sel,
            observer,
            sel(c"handleExternalActivate:"),
            activate_name,
            null_mut(),
        );
        addr
    };

    SubscriptionGuard::new(move || {
        if let Ok(mut map) = outside_registry().lock() {
            map.remove(&observer_addr);
        }
        let _pool = AutoreleasePool::new();
        // SAFETY: Detaches the retained observer from both notification centers and releases it.
        unsafe {
            let observer = observer_addr as *mut c_void;
            if !observer.is_null() {
                let default_nc = msg_ptr0(cls(c"NSNotificationCenter"), sel(c"defaultCenter"));
                msg_void1_ptr(default_nc, sel(c"removeObserver:"), observer);
                let ws_nc = msg_ptr0(shared_workspace(), sel(c"notificationCenter"));
                msg_void1_ptr(ws_nc, sel(c"removeObserver:"), observer);
                msg_void0(observer, sel(c"release"));
            }
        }
    })
}
