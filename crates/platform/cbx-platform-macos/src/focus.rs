//! macOS external foreground window tracking, exact PID focus restoration, running desktop
//! application enumeration, Accessibility caret geometry, `CGWindowListCopyWindowInfo` fullscreen
//! detection, and auxiliary popup (`HoverPreview` / `TrayMenu`) coordination.

#[cfg(not(target_os = "macos"))]
use cbx_model::{
    ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, ScreenRect,
};
#[cfg(not(target_os = "macos"))]
use cbx_platform_shared::WindowFocusBackend;

const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
const NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE: usize = 1 << 1;
const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
const NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY: usize = 1 << 8;

/// Collection behavior applied when auxiliary popups are visible across Spaces.
pub const POPUP_VISIBLE_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
    | NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

/// Collection behavior applied when auxiliary popups hide so subsequent invocations move to the active Space.
pub const POPUP_HIDDEN_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
    | NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

/// Returns the mutually consistent AppKit `NSWindowCollectionBehavior` bitmask for popup visibility.
pub const fn popup_collection_behavior(visible: bool) -> usize {
    if visible {
        POPUP_VISIBLE_COLLECTION_BEHAVIOR
    } else {
        POPUP_HIDDEN_COLLECTION_BEHAVIOR
    }
}

/// Converts a physical popup corner radius in pixels into AppKit logical points.
pub fn popup_logical_corner_radius(phys_radius: i32, backing_scale: f64) -> f64 {
    let scale = if backing_scale.is_finite() && (0.5..=8.0).contains(&backing_scale) {
        backing_scale
    } else {
        1.0
    };
    (f64::from(phys_radius.max(0)) / scale).max(0.0)
}

/// Filters degenerate or whole-container Accessibility `AXBoundsForRange` rectangles so only
/// genuine text insertion carets are accepted.
pub fn is_valid_ax_caret_size(width_pts: f64, height_pts: f64) -> bool {
    width_pts.is_finite()
        && height_pts.is_finite()
        && height_pts > 0.0
        && height_pts <= 400.0
        && (0.0..=200.0).contains(&width_pts)
}

/// Pure gate deciding whether `target_pid` genuinely owns macOS keyboard routing prior to emitting
/// synthetic `Cmd+V` keystrokes.
///
/// Rejects false-positive readiness whenever ClipboardX's own `NonactivatingPanel` still holds
/// `[NSApp keyWindow]` (`own_holds_key == true`) or when Accessibility reports ClipboardX itself
/// (`ax_focused_pid == Some(self_pid)`) as the focused keyboard receiver.
pub const fn is_macos_target_ready_for_paste(
    own_holds_key: bool,
    frontmost_pid: Option<i32>,
    ax_focused_pid: Option<i32>,
    self_pid: i32,
    target_pid: i32,
) -> bool {
    if target_pid <= 0 || own_holds_key {
        return false;
    }
    if !matches!(frontmost_pid, Some(fp) if fp == target_pid) {
        return false;
    }
    if matches!(ax_focused_pid, Some(ap) if ap == self_pid) {
        return false;
    }
    true
}

/// macOS AppKit / Accessibility / CoreGraphics backend implementing [`WindowFocusBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosWindowFocusBackend;

impl MacosWindowFocusBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::collections::BTreeSet;
    use std::ffi::c_void;
    use std::ptr::null_mut;

    use cbx_model::{
        ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, RoundedBox,
        ScreenRect, WindowRole, compute_hover_popup_layout, compute_transient_popup_origin,
        global_window_chrome, global_window_roles, point_in_rect, rect_covers_display,
    };
    use cbx_platform_shared::WindowFocusBackend;

    use super::{
        MacosWindowFocusBackend, POPUP_VISIBLE_COLLECTION_BEHAVIOR,
        is_macos_target_ready_for_paste, is_valid_ax_caret_size, popup_collection_behavior,
        popup_logical_corner_radius,
    };
    use crate::ffi::appkit::{
        NS_APPLICATION_ACTIVATE_ALL_WINDOWS, NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
        NS_APPLICATION_ACTIVATION_POLICY_REGULAR, NS_FLOATING_WINDOW_LEVEL,
        apply_transparent_custom_shadow_chrome, capture_active_window_for_role,
        cursor_screen_pos_phys, expand_bounds_by_margin, inset_rect_by_margin,
        main_window_corner_radius_phys_at, main_window_visual_rect_phys, monitor_work_area_at_phys,
        order_panel_front_and_make_key, own_panel_holds_key, relinquish_all_own_key_windows,
        resolve_role_window, set_own_panel_holds_key, set_window_frame_phys, shared_application,
        shared_workspace, snapshot_display_space, window_frame_rect_phys,
    };
    use crate::ffi::ax_cg::{
        AXUIElementCopyAttributeValue, AXUIElementCopyParameterizedAttributeValue,
        AXUIElementCreateApplication, AXUIElementCreateSystemWide, AXUIElementGetPid,
        AXValueGetValue, CFArrayGetCount, CFArrayGetValueAtIndex, CFBooleanGetTypeID,
        CFBooleanGetValue, CFDictionaryGetValue, CFGetTypeID,
        CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CfGuard,
        K_AX_VALUE_TYPE_CGPOINT, K_AX_VALUE_TYPE_CGRECT, K_AX_VALUE_TYPE_CGSIZE,
        K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS, K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY, cf_str,
        cfnumber_to_i32, cfstring_to_rust, is_accessibility_trusted,
    };
    use crate::ffi::objc::{
        AutoreleasePool, CgPoint, CgRect, CgSize, cls, msg_bool0, msg_bool1_ptr, msg_bool1_usize,
        msg_f64_0, msg_i32_0, msg_isize0, msg_ptr0, msg_ptr1_i32, msg_ptr1_usize, msg_usize0,
        msg_void0, msg_void1_bool, msg_void1_f64, msg_void1_isize, msg_void1_ptr, msg_void1_usize,
        nsstring_to_rust_trimmed, sel,
    };

    fn frontmost_application_pid() -> Option<i32> {
        let _pool = AutoreleasePool::new();
        // SAFETY: Queries `[NSWorkspace sharedWorkspace].frontmostApplication.processIdentifier`.
        let pid = unsafe {
            let ws = shared_workspace();
            let app = msg_ptr0(ws, sel(c"frontmostApplication"));
            if app.is_null() {
                return None;
            }
            msg_i32_0(app, sel(c"processIdentifier"))
        };
        if pid > 0 { Some(pid) } else { None }
    }

    fn query_ax_focused_application_pid() -> Option<i32> {
        if !is_accessibility_trusted() {
            return None;
        }
        let attr_app = cf_str("AXFocusedApplication")?;
        // SAFETY: Thread-safe system-wide Accessibility query inspecting `AXFocusedApplication`'s PID.
        unsafe {
            let sys = AXUIElementCreateSystemWide();
            let sys_guard = CfGuard::from_owned(sys.cast())?;
            let mut app_raw: *mut c_void = null_mut();
            if AXUIElementCopyAttributeValue(
                sys_guard.as_ptr().cast_mut(),
                attr_app.as_ptr(),
                &mut app_raw,
            ) != 0
            {
                return None;
            }
            let app_guard = CfGuard::from_owned(app_raw.cast())?;
            let mut pid: i32 = 0;
            if AXUIElementGetPid(app_guard.as_ptr(), &mut pid) == 0 && pid > 0 {
                Some(pid)
            } else {
                None
            }
        }
    }

    fn copy_focused_ax_window(pid: i32) -> Option<CfGuard> {
        if pid <= 0 || !is_accessibility_trusted() {
            return None;
        }
        let attr_focused_window = cf_str("AXFocusedWindow")?;
        // SAFETY: Creates an owned `AXUIElementRef` for `pid`, queries `AXFocusedWindow`, and wraps
        // both CoreFoundation references in `CfGuard` for deterministic `CFRelease`.
        unsafe {
            let app_ax = AXUIElementCreateApplication(pid);
            let app_guard = CfGuard::from_owned(app_ax.cast())?;
            let mut win_raw: *mut c_void = null_mut();
            if AXUIElementCopyAttributeValue(
                app_guard.as_ptr().cast_mut(),
                attr_focused_window.as_ptr(),
                &mut win_raw,
            ) != 0
            {
                return None;
            }
            CfGuard::from_owned(win_raw.cast())
        }
    }

    fn query_focused_window_title(pid: i32) -> Option<String> {
        let win_guard = copy_focused_ax_window(pid)?;
        let attr_title = cf_str("AXTitle")?;
        // SAFETY: Queries owned `AXTitle` on `win_guard` and immediately releases it via `CfGuard`.
        unsafe {
            let mut title_raw: *mut c_void = null_mut();
            if AXUIElementCopyAttributeValue(
                win_guard.as_ptr().cast_mut(),
                attr_title.as_ptr(),
                &mut title_raw,
            ) != 0
            {
                return None;
            }
            let title_guard = CfGuard::from_owned(title_raw.cast())?;
            cfstring_to_rust(title_guard.as_ptr())
        }
    }

    fn query_ax_window_fullscreen(pid: i32, display_frames_pts: &[ScreenRect]) -> bool {
        let Some(win_guard) = copy_focused_ax_window(pid) else {
            return false;
        };
        if let Some(attr_fs) = cf_str("AXFullScreen") {
            // SAFETY: Queries optional `AXFullScreen` boolean attribute on the focused window.
            let is_fs = unsafe {
                let mut fs_raw: *mut c_void = null_mut();
                if AXUIElementCopyAttributeValue(
                    win_guard.as_ptr().cast_mut(),
                    attr_fs.as_ptr(),
                    &mut fs_raw,
                ) == 0
                    && let Some(fs_guard) = CfGuard::from_owned(fs_raw.cast())
                    && CFGetTypeID(fs_guard.as_ptr()) == CFBooleanGetTypeID()
                {
                    CFBooleanGetValue(fs_guard.as_ptr())
                } else {
                    false
                }
            };
            if is_fs {
                return true;
            }
        }

        let (Some(attr_pos), Some(attr_size)) = (cf_str("AXPosition"), cf_str("AXSize")) else {
            return false;
        };
        // SAFETY: Reads `AXPosition` (`CGPoint`) and `AXSize` (`CGSize`) into stack structs.
        let rect_pts = unsafe {
            let mut pos_raw: *mut c_void = null_mut();
            let mut size_raw: *mut c_void = null_mut();
            if AXUIElementCopyAttributeValue(
                win_guard.as_ptr().cast_mut(),
                attr_pos.as_ptr(),
                &mut pos_raw,
            ) != 0
                || AXUIElementCopyAttributeValue(
                    win_guard.as_ptr().cast_mut(),
                    attr_size.as_ptr(),
                    &mut size_raw,
                ) != 0
            {
                return false;
            }
            let (Some(pos_guard), Some(size_guard)) = (
                CfGuard::from_owned(pos_raw.cast()),
                CfGuard::from_owned(size_raw.cast()),
            ) else {
                return false;
            };
            let mut pos = CgPoint::default();
            let mut size = CgSize::default();
            if !AXValueGetValue(
                pos_guard.as_ptr(),
                K_AX_VALUE_TYPE_CGPOINT,
                (&mut pos as *mut CgPoint).cast(),
            ) || !AXValueGetValue(
                size_guard.as_ptr(),
                K_AX_VALUE_TYPE_CGSIZE,
                (&mut size as *mut CgSize).cast(),
            ) {
                return false;
            }
            (
                pos.x.round() as i32,
                pos.y.round() as i32,
                (pos.x + size.width).round() as i32,
                (pos.y + size.height).round() as i32,
            )
        };

        display_frames_pts
            .iter()
            .any(|&frame| rect_covers_display(rect_pts, frame, 2))
    }

    fn query_cg_window_list_fullscreen(pid: i32, display_frames_pts: &[ScreenRect]) -> bool {
        if pid <= 0 || display_frames_pts.is_empty() {
            return false;
        }
        let (Some(key_pid), Some(key_layer), Some(key_bounds)) = (
            cf_str("kCGWindowOwnerPID"),
            cf_str("kCGWindowLayer"),
            cf_str("kCGWindowBounds"),
        ) else {
            return false;
        };

        let opts =
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS;
        // SAFETY: `CGWindowListCopyWindowInfo` returns an owned `CFArrayRef` of `CFDictionaryRef`s
        // wrapped in `CfGuard`; dictionary entries follow the Get Rule while `list_guard` lives.
        unsafe {
            let raw_list = CGWindowListCopyWindowInfo(opts, 0);
            let Some(list_guard) = CfGuard::from_owned(raw_list) else {
                return false;
            };
            let count = CFArrayGetCount(list_guard.as_ptr());
            for idx in 0..count {
                let dict = CFArrayGetValueAtIndex(list_guard.as_ptr(), idx);
                if dict.is_null() {
                    continue;
                }
                let owner_val = CFDictionaryGetValue(dict, key_pid.as_ptr());
                if cfnumber_to_i32(owner_val) != Some(pid) {
                    continue;
                }
                let layer_val = CFDictionaryGetValue(dict, key_layer.as_ptr());
                if cfnumber_to_i32(layer_val).unwrap_or(-1) != 0 {
                    continue;
                }
                let bounds_dict = CFDictionaryGetValue(dict, key_bounds.as_ptr());
                if bounds_dict.is_null() {
                    continue;
                }
                let mut cg_rect = CgRect::default();
                if !CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut cg_rect) {
                    continue;
                }
                let rect_pts = (
                    cg_rect.origin.x.round() as i32,
                    cg_rect.origin.y.round() as i32,
                    (cg_rect.origin.x + cg_rect.size.width).round() as i32,
                    (cg_rect.origin.y + cg_rect.size.height).round() as i32,
                );
                if display_frames_pts
                    .iter()
                    .any(|&frame| rect_covers_display(rect_pts, frame, 2))
                {
                    return true;
                }
            }
            false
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

    fn main_window_visual_rect_inner() -> Option<ScreenRect> {
        let _pool = AutoreleasePool::new();
        // SAFETY: Queries validated main `NSWindow` visual rect inset by its custom shadow margin.
        unsafe {
            let win = resolve_role_window(WindowRole::Main)?;
            Some(main_window_visual_rect_phys(win))
        }
    }

    fn restore_main_focus_from_hover_preview_inner() {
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
                order_panel_front_and_make_key(main);
            }
        }
    }

    impl WindowFocusBackend for MacosWindowFocusBackend {
        fn query_active_window_info(&self) -> ActiveWindowInfo {
            let _pool = AutoreleasePool::new();
            // SAFETY: Reads `frontmostApplication` metadata from `NSWorkspace`.
            let (app_name, app_id, pid) = unsafe {
                let ws = shared_workspace();
                let app = msg_ptr0(ws, sel(c"frontmostApplication"));
                if app.is_null() {
                    return ActiveWindowInfo::default();
                }
                let app_name = nsstring_to_rust_trimmed(msg_ptr0(app, sel(c"localizedName")));
                let app_id = nsstring_to_rust_trimmed(msg_ptr0(app, sel(c"bundleIdentifier")));
                let pid = msg_i32_0(app, sel(c"processIdentifier"));
                (app_name, app_id, pid)
            };
            let window_title = query_focused_window_title(pid);
            ActiveWindowInfo {
                app_name,
                app_id,
                window_title,
            }
        }

        fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
            let self_pid = std::process::id() as i32;
            let pid = frontmost_application_pid()?;
            if pid == self_pid {
                None
            } else {
                Some(ForegroundWindowToken(pid as isize))
            }
        }

        fn restore_foreground_window(
            &self,
            token: ForegroundWindowToken,
        ) -> Result<(), PlatformError> {
            self.relinquish_own_window_focus();
            let Ok(pid) = i32::try_from(token.0) else {
                return Ok(());
            };
            if pid <= 0 {
                return Ok(());
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Yields cooperative activation on macOS 14+ when available and activates the
            // target `NSRunningApplication` by PID so its key window regains keyboard focus immediately.
            unsafe {
                let target_app = msg_ptr1_i32(
                    cls(c"NSRunningApplication"),
                    sel(c"runningApplicationWithProcessIdentifier:"),
                    pid,
                );
                if !target_app.is_null() {
                    let ns_app = shared_application();
                    if !ns_app.is_null() {
                        let yield_sel = sel(c"yieldActivationToApplication:");
                        if msg_bool1_ptr(ns_app, sel(c"respondsToSelector:"), yield_sel) {
                            msg_void1_ptr(ns_app, yield_sel, target_app);
                        }
                    }
                    let _ = msg_bool1_usize(
                        target_app,
                        sel(c"activateWithOptions:"),
                        NS_APPLICATION_ACTIVATE_ALL_WINDOWS
                            | NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
                    );
                }
            }
            Ok(())
        }

        fn relinquish_own_window_focus(&self) {
            let _pool = AutoreleasePool::new();
            // SAFETY: Synchronously resigns any ClipboardX `keyWindow` and deactivates `NSApp`.
            unsafe {
                relinquish_all_own_key_windows();
            }
        }

        fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
            let Ok(target_pid) = i32::try_from(token.0) else {
                return false;
            };
            let self_pid = std::process::id() as i32;
            is_macos_target_ready_for_paste(
                own_panel_holds_key(),
                frontmost_application_pid(),
                query_ax_focused_application_pid(),
                self_pid,
                target_pid,
            )
        }

        fn is_own_process_foreground(&self) -> bool {
            if own_panel_holds_key() {
                return true;
            }
            let self_pid = std::process::id() as i32;
            frontmost_application_pid() == Some(self_pid)
        }

        fn list_running_desktop_apps(&self) -> Vec<String> {
            let _pool = AutoreleasePool::new();
            let mut names = BTreeSet::new();
            // SAFETY: Enumerates regular desktop applications from
            // `[NSWorkspace sharedWorkspace].runningApplications`.
            unsafe {
                let ws = shared_workspace();
                let apps = msg_ptr0(ws, sel(c"runningApplications"));
                let count = msg_usize0(apps, sel(c"count"));
                let obj_at = sel(c"objectAtIndex:");
                let policy_sel = sel(c"activationPolicy");
                let name_sel = sel(c"localizedName");
                for i in 0..count {
                    let app = msg_ptr1_usize(apps, obj_at, i);
                    if app.is_null() {
                        continue;
                    }
                    if msg_isize0(app, policy_sel) == NS_APPLICATION_ACTIVATION_POLICY_REGULAR
                        && let Some(name) = nsstring_to_rust_trimmed(msg_ptr0(app, name_sel))
                        && !name.eq_ignore_ascii_case("ClipboardX")
                    {
                        names.insert(name);
                    }
                }
            }
            names.into_iter().collect()
        }

        fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
            if !is_accessibility_trusted() {
                return None;
            }
            let attr_focused = cf_str("AXFocusedUIElement")?;
            let attr_range = cf_str("AXSelectedTextRange")?;
            let attr_bounds = cf_str("AXBoundsForRange")?;

            // SAFETY: Queries the system-wide focused AX element's caret bounds; every returned
            // CoreFoundation object is owned and released via `CfGuard`.
            let rect = unsafe {
                let sys = AXUIElementCreateSystemWide();
                let sys_guard = CfGuard::from_owned(sys.cast())?;

                let mut focused: *mut c_void = null_mut();
                if AXUIElementCopyAttributeValue(
                    sys_guard.as_ptr().cast_mut(),
                    attr_focused.as_ptr(),
                    &mut focused,
                ) != 0
                {
                    return None;
                }
                let focused_guard = CfGuard::from_owned(focused.cast())?;

                let mut range_val: *mut c_void = null_mut();
                if AXUIElementCopyAttributeValue(
                    focused_guard.as_ptr().cast_mut(),
                    attr_range.as_ptr(),
                    &mut range_val,
                ) != 0
                {
                    return None;
                }
                let range_guard = CfGuard::from_owned(range_val.cast())?;

                let mut bounds_val: *mut c_void = null_mut();
                if AXUIElementCopyParameterizedAttributeValue(
                    focused_guard.as_ptr().cast_mut(),
                    attr_bounds.as_ptr(),
                    range_guard.as_ptr(),
                    &mut bounds_val,
                ) != 0
                {
                    return None;
                }
                let bounds_guard = CfGuard::from_owned(bounds_val.cast())?;

                let mut rect = CgRect::default();
                if !AXValueGetValue(
                    bounds_guard.as_ptr(),
                    K_AX_VALUE_TYPE_CGRECT,
                    (&mut rect as *mut CgRect).cast(),
                ) {
                    return None;
                }
                rect
            };

            if !is_valid_ax_caret_size(rect.size.width, rect.size.height) {
                return None;
            }
            let (_, space) = snapshot_display_space();
            space
                .top_left_float_rect_to_phys(
                    rect.origin.x,
                    rect.origin.y,
                    rect.size.width.max(1.0),
                    rect.size.height,
                )
                .or_else(|| {
                    let l = rect.origin.x.round() as i32;
                    let t = rect.origin.y.round() as i32;
                    let w = rect.size.width.max(1.0).round() as i32;
                    let h = rect.size.height.max(1.0).round() as i32;
                    Some((l, t, l + w, t + h))
                })
        }

        fn is_fullscreen_app_active(&self) -> bool {
            let self_pid = std::process::id() as i32;
            let Some(pid) = frontmost_application_pid() else {
                return false;
            };
            if pid == self_pid {
                return false;
            }
            let (_, space) = snapshot_display_space();
            let frames_pts = space.all_frames_pts();
            query_ax_window_fullscreen(pid, &frames_pts)
                || query_cg_window_list_fullscreen(pid, &frames_pts)
        }

        fn register_hover_preview_window(&self) {
            capture_active_window_for_role(WindowRole::HoverPreview);
        }

        fn reset_hover_preview_window(&self) {
            global_window_roles().unregister(WindowRole::HoverPreview);
            global_window_chrome().set_hover_card_rect_phys(None);
        }

        fn register_tray_popup_window(&self) {
            capture_active_window_for_role(WindowRole::TrayMenu);
        }

        fn reset_tray_popup_window(&self) {
            global_window_roles().unregister(WindowRole::TrayMenu);
        }

        fn configure_transient_popup_window(
            &self,
            phys_anchor_x: i32,
            phys_anchor_y: i32,
            phys_visual_w: i32,
            phys_visual_h: i32,
            phys_shadow_margin: i32,
        ) {
            global_window_chrome().set_tray_shadow_margin_phys(phys_shadow_margin);
            let _pool = AutoreleasePool::new();
            let Some(work) =
                monitor_work_area_at_phys(phys_anchor_x, phys_anchor_y).or_else(|| {
                    let (cx, cy) = cursor_screen_pos_phys()?;
                    monitor_work_area_at_phys(cx, cy)
                })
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
            // SAFETY: Positions the registered tray/context menu `NSWindow` floating beside the anchor.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::TrayMenu) {
                    msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL + 1);
                    msg_void1_usize(
                        win,
                        sel(c"setCollectionBehavior:"),
                        POPUP_VISIBLE_COLLECTION_BEHAVIOR,
                    );
                    if phys_shadow_margin > 0 {
                        apply_transparent_custom_shadow_chrome(win);
                        let (ox, oy, ow, oh) = expand_bounds_by_margin(
                            x,
                            y,
                            phys_visual_w,
                            phys_visual_h,
                            phys_shadow_margin,
                        );
                        set_window_frame_phys(win, ox, oy, ow, oh);
                    } else {
                        apply_fit_to_card_native_surface(win, 12.0);
                        set_window_frame_phys(win, x, y, phys_visual_w, phys_visual_h);
                        msg_void0(win, sel(c"invalidateShadow"));
                    }
                    msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
                    set_own_panel_holds_key(true);
                }
            }
        }

        fn position_hover_preview_popup(&self, placement: HoverPopupPlacement) -> bool {
            let Some(main_rect) = main_window_visual_rect_inner() else {
                return true;
            };
            let main_center = (
                main_rect.0 + (main_rect.2 - main_rect.0) / 2,
                main_rect.1 + (main_rect.3 - main_rect.1) / 2,
            );
            let work = monitor_work_area_at_phys(main_center.0, main_center.1)
                .unwrap_or((0, 0, 1920, 1080));
            let (_, on_left, card_rect) = compute_hover_popup_layout(main_rect, work, placement);
            global_window_chrome().set_hover_card_rect_phys(Some(card_rect));

            let card_w = (card_rect.2 - card_rect.0).max(24);
            let card_h = (card_rect.3 - card_rect.1).max(24);
            let (_, display_space) = snapshot_display_space();
            let fallback_scale = display_space
                .scale_for_point_phys(card_rect.0 + card_w / 2, card_rect.1 + card_h / 2);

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
                    set_window_frame_phys(win, card_rect.0, card_rect.1, card_w, card_h);
                    msg_void0(win, sel(c"invalidateShadow"));
                    msg_void0(win, sel(c"orderFrontRegardless"));
                }
            }
            on_left
        }

        fn hide_hover_preview_popup(&self) {
            restore_main_focus_from_hover_preview_inner();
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

        fn activate_hover_preview_popup(&self) {
            if !self.is_own_process_foreground() {
                return;
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Makes the visible hover preview `NSWindow` key in-place for text selection.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::HoverPreview)
                    && msg_bool0(win, sel(c"isVisible"))
                {
                    msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
                    set_own_panel_holds_key(true);
                }
            }
        }

        fn restore_main_window_focus_from_hover_preview(&self) {
            restore_main_focus_from_hover_preview_inner();
        }

        fn is_cursor_over_main_window(&self) -> Option<bool> {
            let (cx, cy) = cursor_screen_pos_phys()?;
            let _pool = AutoreleasePool::new();
            // SAFETY: Checks main `NSWindow` visibility and tests cursor against its rounded inner
            // visual card bounds (excluding the 14pt transparent custom shadow margin).
            unsafe {
                let win = resolve_role_window(WindowRole::Main)?;
                if !msg_bool0(win, sel(c"isVisible")) {
                    return Some(false);
                }
                let (l, t, r, b) = main_window_visual_rect_phys(win);
                let radius = main_window_corner_radius_phys_at(l + (r - l) / 2, t + (b - t) / 2);
                Some(
                    RoundedBox {
                        left: l,
                        top: t,
                        right: r,
                        bottom: b,
                        radius,
                    }
                    .contains_point(cx, cy, true),
                )
            }
        }

        fn is_cursor_over_hover_preview(&self) -> Option<bool> {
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
                let rect = window_frame_rect_phys(win);
                Some(point_in_rect(rect, cx, cy))
            }
        }

        fn is_cursor_over_tray_menu(&self) -> Option<bool> {
            let (cx, cy) = cursor_screen_pos_phys()?;
            let _pool = AutoreleasePool::new();
            // SAFETY: Queries validated tray/context menu `NSWindow` visibility and inner visual bounds.
            unsafe {
                let win = resolve_role_window(WindowRole::TrayMenu)?;
                if !msg_bool0(win, sel(c"isVisible")) {
                    return Some(false);
                }
                let outer = window_frame_rect_phys(win);
                let margin = global_window_chrome().tray_shadow_margin_phys();
                let inner = inset_rect_by_margin(outer, margin);
                Some(point_in_rect(inner, cx, cy))
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl WindowFocusBackend for MacosWindowFocusBackend {
    fn query_active_window_info(&self) -> ActiveWindowInfo {
        ActiveWindowInfo::default()
    }

    fn capture_foreground_window(&self) -> Option<ForegroundWindowToken> {
        None
    }

    fn restore_foreground_window(
        &self,
        _token: ForegroundWindowToken,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    fn is_foreground_window(&self, _token: ForegroundWindowToken) -> bool {
        false
    }

    fn is_own_process_foreground(&self) -> bool {
        false
    }

    fn list_running_desktop_apps(&self) -> Vec<String> {
        Vec::new()
    }

    fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn register_hover_preview_window(&self) {}

    fn reset_hover_preview_window(&self) {
        cbx_model::global_window_roles().unregister(cbx_model::WindowRole::HoverPreview);
        cbx_model::global_window_chrome().set_hover_card_rect_phys(None);
    }

    fn register_tray_popup_window(&self) {}

    fn reset_tray_popup_window(&self) {
        cbx_model::global_window_roles().unregister(cbx_model::WindowRole::TrayMenu);
    }

    fn configure_transient_popup_window(
        &self,
        _phys_anchor_x: i32,
        _phys_anchor_y: i32,
        _phys_visual_w: i32,
        _phys_visual_h: i32,
        phys_shadow_margin: i32,
    ) {
        cbx_model::global_window_chrome().set_tray_shadow_margin_phys(phys_shadow_margin);
    }

    fn position_hover_preview_popup(&self, _placement: HoverPopupPlacement) -> bool {
        true
    }

    fn hide_hover_preview_popup(&self) {
        cbx_model::global_window_chrome().set_hover_card_rect_phys(None);
    }

    fn activate_hover_preview_popup(&self) {}

    fn restore_main_window_focus_from_hover_preview(&self) {}

    fn is_cursor_over_main_window(&self) -> Option<bool> {
        None
    }

    fn is_cursor_over_hover_preview(&self) -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_bounds_validator_rejects_degenerate_and_oversized_boxes() {
        assert!(is_valid_ax_caret_size(2.0, 18.0));
        assert!(is_valid_ax_caret_size(0.0, 16.0));
        assert!(!is_valid_ax_caret_size(2.0, 0.0));
        assert!(!is_valid_ax_caret_size(-1.0, 18.0));
        assert!(!is_valid_ax_caret_size(250.0, 18.0));
        assert!(!is_valid_ax_caret_size(2.0, 500.0));
        assert!(!is_valid_ax_caret_size(f64::NAN, 18.0));
    }

    #[test]
    fn popup_collection_behavior_and_corner_radius_remain_consistent() {
        let vis = popup_collection_behavior(true);
        let hid = popup_collection_behavior(false);
        assert_ne!(vis, hid);
        assert_eq!(vis & NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE, 0);
        assert_eq!(hid & NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES, 0);
        assert_eq!(popup_logical_corner_radius(24, 2.0), 12.0);
        assert_eq!(popup_logical_corner_radius(12, 0.0), 12.0);
    }

    #[test]
    fn counterexample_nonactivating_panel_holding_key_window_blocks_premature_cmd_v_paste() {
        let self_pid = 9001;
        let editor_pid = 4242;

        // Exact macOS capsule click failure scenario: `NSWorkspace.frontmostApplication` still
        // reports `editor_pid`, while ClipboardX's shrinking `NSPanel` holds `[NSApp keyWindow]`
        // or Accessibility keyboard focus.
        assert!(!is_macos_target_ready_for_paste(
            true,
            Some(editor_pid),
            Some(editor_pid),
            self_pid,
            editor_pid,
        ));
        assert!(!is_macos_target_ready_for_paste(
            false,
            Some(editor_pid),
            Some(self_pid),
            self_pid,
            editor_pid,
        ));

        // Once `relinquish_own_window_focus` resigns keyWindow and Accessibility focus leaves
        // `self_pid`, paste emission proceeds cleanly.
        assert!(is_macos_target_ready_for_paste(
            false,
            Some(editor_pid),
            Some(editor_pid),
            self_pid,
            editor_pid,
        ));
        assert!(is_macos_target_ready_for_paste(
            false,
            Some(editor_pid),
            None,
            self_pid,
            editor_pid,
        ));
    }
}
