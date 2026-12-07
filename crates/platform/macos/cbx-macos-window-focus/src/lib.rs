#![allow(unsafe_code)]

//! macOS external foreground window tracking, exact PID focus restoration, running desktop
//! application enumeration, Accessibility caret geometry, `CGWindowListCopyWindowInfo` fullscreen
//! detection, and auxiliary popup (`HoverPreview` / `TrayMenu`) coordination.

#[cfg(target_os = "macos")]
mod objc_ffi;
#[cfg(target_os = "macos")]
mod popup;

#[cfg(not(target_os = "macos"))]
use cbx_model::{
    ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, ScreenRect,
};
#[cfg(not(target_os = "macos"))]
use cbx_plat_window_focus::WindowFocusBackend;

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
        ActiveWindowInfo, ForegroundWindowToken, HoverPopupPlacement, PlatformError, ScreenRect,
        WindowRole, global_window_chrome, global_window_roles, rect_covers_display,
    };
    use cbx_plat_window_focus::WindowFocusBackend;

    use super::{MacosWindowFocusBackend, is_valid_ax_caret_size};
    use crate::objc_ffi::{
        AXIsProcessTrusted, AXUIElementCopyAttributeValue,
        AXUIElementCopyParameterizedAttributeValue, AXUIElementCreateApplication,
        AXUIElementCreateSystemWide, AXValueGetValue, AutoreleasePool, CFArrayGetCount,
        CFArrayGetValueAtIndex, CFBooleanGetTypeID, CFBooleanGetValue, CFDictionaryGetValue,
        CFGetTypeID, CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CfGuard,
        CgPoint, CgRect, CgSize, K_AX_VALUE_TYPE_CGPOINT, K_AX_VALUE_TYPE_CGRECT,
        K_AX_VALUE_TYPE_CGSIZE, K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
        K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY, NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
        NS_APPLICATION_ACTIVATION_POLICY_REGULAR, cf_str, cfnumber_to_i32, cfstring_to_rust, cls,
        msg_bool1_usize, msg_i32_0, msg_isize0, msg_ptr0, msg_ptr1_i32, msg_ptr1_usize, msg_usize0,
        nsstring_to_rust, sel, shared_workspace, snapshot_display_space,
    };
    use crate::popup;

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

    fn is_ax_trusted() -> bool {
        // SAFETY: `AXIsProcessTrusted` is a read-only ApplicationServices query.
        unsafe { AXIsProcessTrusted() }
    }

    fn copy_focused_ax_window(pid: i32) -> Option<CfGuard> {
        if pid <= 0 || !is_ax_trusted() {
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
                let app_name = nsstring_to_rust(msg_ptr0(app, sel(c"localizedName")));
                let app_id = nsstring_to_rust(msg_ptr0(app, sel(c"bundleIdentifier")));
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
            let Ok(pid) = i32::try_from(token.0) else {
                return Ok(());
            };
            if pid <= 0 {
                return Ok(());
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Activates the target application by PID via `NSRunningApplication`.
            unsafe {
                let app = msg_ptr1_i32(
                    cls(c"NSRunningApplication"),
                    sel(c"runningApplicationWithProcessIdentifier:"),
                    pid,
                );
                if !app.is_null() {
                    let _ = msg_bool1_usize(
                        app,
                        sel(c"activateWithOptions:"),
                        NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS,
                    );
                }
            }
            Ok(())
        }

        fn is_foreground_window(&self, token: ForegroundWindowToken) -> bool {
            let Ok(target_pid) = i32::try_from(token.0) else {
                return false;
            };
            if target_pid <= 0 {
                return false;
            }
            frontmost_application_pid() == Some(target_pid)
        }

        fn is_own_process_foreground(&self) -> bool {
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
                        && let Some(name) = nsstring_to_rust(msg_ptr0(app, name_sel))
                        && !name.eq_ignore_ascii_case("ClipboardX")
                    {
                        names.insert(name);
                    }
                }
            }
            names.into_iter().collect()
        }

        fn foreground_caret_screen_rect(&self) -> Option<ScreenRect> {
            if !is_ax_trusted() {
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
            popup::capture_active_window_for_role(WindowRole::HoverPreview);
        }

        fn reset_hover_preview_window(&self) {
            global_window_roles().unregister(WindowRole::HoverPreview);
            global_window_chrome().set_hover_card_rect_phys(None);
        }

        fn register_tray_popup_window(&self) {
            popup::capture_active_window_for_role(WindowRole::TrayMenu);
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
            popup::configure_transient_popup(
                phys_anchor_x,
                phys_anchor_y,
                phys_visual_w,
                phys_visual_h,
                phys_shadow_margin,
            );
        }

        fn position_hover_preview_popup(&self, placement: HoverPopupPlacement) -> bool {
            popup::position_hover_preview(placement)
        }

        fn hide_hover_preview_popup(&self) {
            popup::hide_hover_preview();
        }

        fn activate_hover_preview_popup(&self) {
            popup::activate_hover_preview(self.is_own_process_foreground());
        }

        fn restore_main_window_focus_from_hover_preview(&self) {
            popup::restore_main_focus_from_hover_preview();
        }

        fn is_cursor_over_main_window(&self) -> Option<bool> {
            popup::cursor_over_main_window()
        }

        fn is_cursor_over_hover_preview(&self) -> Option<bool> {
            popup::cursor_over_hover_preview()
        }

        fn is_cursor_over_tray_menu(&self) -> Option<bool> {
            popup::cursor_over_tray_menu()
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
}
