//! macOS AppKit `NSWindow` framing, menu-bar Accessory activation policy, multi-Space floating
//! z-order, screen-capture exclusion, pin-sticker chrome, and multi-monitor visual bounds clamping.

#[cfg(not(target_os = "macos"))]
use cbx_model::{ScreenPoint, ScreenRect, WindowResizeEdge};
#[cfg(any(not(target_os = "macos"), test))]
use cbx_platform_shared::WindowFrameBackend;

/// `NSWindowCollectionBehaviorCanJoinAllSpaces` (`1 << 0`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES: usize = 1 << 0;
/// `NSWindowCollectionBehaviorMoveToActiveSpace` (`1 << 1`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE: usize = 1 << 1;
/// `NSWindowCollectionBehaviorStationary` (`1 << 4`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY: usize = 1 << 4;
/// `NSWindowCollectionBehaviorFullScreenAuxiliary` (`1 << 8`).
pub const NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY: usize = 1 << 8;

/// `NSWindowSharingNone` (`0`): excludes window content from screen capture and screen sharing.
pub const NS_WINDOW_SHARING_NONE: usize = 0;
/// `NSWindowSharingReadOnly` (`1`): default macOS window sharing mode.
pub const NS_WINDOW_SHARING_READ_ONLY: usize = 1;

/// Collection behavior applied when hiding the main panel so subsequent invocations relocate
/// cleanly onto the active display Space instead of remaining pinned to an inactive Space.
pub const MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
    | NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

/// Collection behavior applied when showing or foregrounding the main panel so it floats above
/// full-screen apps and secondary monitors across Spaces.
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

/// Computes the AppKit `contentMinSize` `(outer_min_w_pt, outer_min_h_pt)` in logical points by
/// combining the stage's minimum visual dimensions with both sides of the custom shadow margin.
pub fn content_min_size_points(
    min_logical_w: f32,
    min_logical_h: f32,
    shadow_margin_pt: f32,
) -> (f64, f64) {
    let w = if min_logical_w.is_finite() {
        f64::from(min_logical_w.max(24.0))
    } else {
        38.0
    };
    let h = if min_logical_h.is_finite() {
        f64::from(min_logical_h.max(24.0))
    } else {
        38.0
    };
    let pad = if shadow_margin_pt.is_finite() {
        f64::from(shadow_margin_pt.max(0.0)) * 2.0
    } else {
        0.0
    };
    ((w + pad).max(24.0), (h + pad).max(24.0))
}

/// macOS AppKit backend implementing [`WindowFrameBackend`] for the main panel and pin stickers.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosWindowFrameBackend;

impl MacosWindowFrameBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::ffi::c_void;
    use std::ptr::null_mut;

    use cbx_model::{
        BASE_DPI, CUSTOM_SHADOW_MARGIN_LOGICAL, ScreenPoint, ScreenRect, WindowResizeEdge,
        WindowRole, clamp_origin_in_work_area, global_window_chrome, global_window_roles,
    };
    use cbx_platform_shared::WindowFrameBackend;

    use super::{
        MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR, MacosWindowFrameBackend, content_min_size_points,
        main_window_collection_behavior, sharing_type_for_capture_protection,
    };
    use crate::ffi::appkit::{
        NS_FLOATING_WINDOW_LEVEL, NS_NORMAL_WINDOW_LEVEL, apply_transparent_custom_shadow_chrome,
        apply_window_min_content_size_pts, apply_window_sharing_type,
        capture_active_window_for_role, cursor_screen_pos_phys, ensure_accessory_activation_policy,
        is_nswindow_live, main_window_visual_rect_phys, monitor_work_area_at_phys, nswindow_dpi,
        preserve_capture_protection_if_enabled, resolve_role_window,
        set_main_window_visual_bounds_phys, set_own_panel_holds_key,
        set_window_becomes_key_only_if_needed, shared_application,
    };
    use crate::ffi::objc::{
        AutoreleasePool, msg_ptr0, msg_void0, msg_void1_bool, msg_void1_isize, msg_void1_ptr,
        msg_void1_usize, sel,
    };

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

    impl WindowFrameBackend for MacosWindowFrameBackend {
        fn remember_main_window(&self) {
            let _pool = AutoreleasePool::new();
            // SAFETY: Preserves Accessory policy and validates the cached `NSWindow*` against AppKit.
            unsafe {
                ensure_accessory_activation_policy();
                let cached = global_window_roles().get(WindowRole::Main) as *mut c_void;
                if is_nswindow_live(cached) {
                    return;
                }
            }
            capture_active_window_for_role(WindowRole::Main);
        }

        fn reset_main_window(&self) {
            let _pool = AutoreleasePool::new();
            let roles = global_window_roles();
            // SAFETY: Switches any still-live main `NSWindow` to hidden-state MoveToActiveSpace
            // behavior before unregistering the role handle, preserving capture protection and
            // Accessory activation policy so no dead Dock icon remains.
            unsafe {
                let cached = roles.get(WindowRole::Main) as *mut c_void;
                if !cached.is_null() && is_nswindow_live(cached) {
                    apply_collection_behavior_to_nswindow(cached, false);
                    preserve_capture_protection_if_enabled(cached);
                }
                roles.unregister(WindowRole::Main);
                set_own_panel_holds_key(false);
                ensure_accessory_activation_policy();
            }
        }

        fn set_main_window_topmost(&self, topmost: bool) {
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

        fn set_main_window_visible(&self, visible: bool) -> bool {
            let _pool = AutoreleasePool::new();
            // SAFETY: Toggles resident main `NSWindow` visibility via `orderFrontRegardless` or
            // `orderOut:` while keeping Space collection behavior and Accessory policy consistent.
            unsafe {
                ensure_accessory_activation_policy();
                let Some(win) = resolve_role_window(WindowRole::Main) else {
                    return false;
                };
                if visible {
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                    msg_void0(win, sel(c"orderFrontRegardless"));
                } else {
                    apply_collection_behavior_to_nswindow(win, false);
                    preserve_capture_protection_if_enabled(win);
                    set_window_becomes_key_only_if_needed(win, true);
                    msg_void1_ptr(win, sel(c"orderOut:"), null_mut());
                    set_own_panel_holds_key(false);
                    ensure_accessory_activation_policy();
                }
                true
            }
        }

        fn set_main_window_capture_protection(&self, enabled: bool) -> bool {
            global_window_chrome().set_desired_capture_protection(enabled);
            let _pool = AutoreleasePool::new();
            let roles = global_window_roles();
            // SAFETY: Applies `NSWindow.setSharingType:` to the registered main window, falling
            // back to `[NSApp mainWindow]` when unreserved for any auxiliary role.
            unsafe {
                let target = resolve_role_window(WindowRole::Main).or_else(|| {
                    let app = shared_application();
                    let main_win = msg_ptr0(app, sel(c"mainWindow"));
                    (!main_win.is_null()
                        && !roles.is_reserved_for_other_role(main_win as usize, WindowRole::Main))
                    .then_some(main_win)
                });
                let Some(win) = target else {
                    return false;
                };
                apply_window_sharing_type(win, sharing_type_for_capture_protection(enabled));
                true
            }
        }

        fn bring_main_window_to_front(&self, keep_topmost: bool) {
            self.set_main_window_topmost(keep_topmost);
            let _pool = AutoreleasePool::new();
            // SAFETY: Full active-input promotion (e.g. search typing / IME or Settings): activates
            // ClipboardX, clears `becomesKeyOnlyIfNeeded`, and makes the main `NSPanel` key.
            unsafe {
                ensure_accessory_activation_policy();
                let app = shared_application();
                msg_void1_bool(app, sel(c"activateIgnoringOtherApps:"), true);
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                    set_window_becomes_key_only_if_needed(win, false);
                    msg_void1_ptr(win, sel(c"makeKeyAndOrderFront:"), null_mut());
                    set_own_panel_holds_key(true);
                }
            }
        }

        fn show_main_window_no_activate(&self, keep_topmost: bool) {
            self.set_main_window_topmost(keep_topmost);
            let _pool = AutoreleasePool::new();
            // SAFETY: Non-activating capsule standby and hover-expand path: raises the main
            // `NSPanel` with `becomesKeyOnlyIfNeeded = true` and `orderFrontRegardless` so neither
            // `frontmostApplication` nor `[NSApp keyWindow]` is stolen from the underlying editor.
            unsafe {
                ensure_accessory_activation_policy();
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                    set_window_becomes_key_only_if_needed(win, true);
                    msg_void0(win, sel(c"orderFrontRegardless"));
                    set_own_panel_holds_key(false);
                }
            }
        }

        fn show_main_window_passive_key(&self, keep_topmost: bool) {
            self.set_main_window_topmost(keep_topmost);
            let _pool = AutoreleasePool::new();
            // SAFETY: Passive hotkey summon on macOS: makes the `NSNonactivatingPanelMask` panel key
            // for arrow/Enter keyboard navigation WITHOUT calling `activateIgnoringOtherApps:`, so
            // external apps never receive `applicationDidResignActive`, while tracking `OWN_PANEL_HOLDS_KEY`
            // so `relinquish_own_window_focus` drains key status synchronously before `Cmd+V`.
            unsafe {
                ensure_accessory_activation_policy();
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                    set_window_becomes_key_only_if_needed(win, false);
                    // Raise within the current level without letting AppKit reorder behind
                    // the foreground application's window when granting keyboard focus.
                    msg_void0(win, sel(c"orderFrontRegardless"));
                    msg_void0(win, sel(c"makeKeyWindow"));
                    set_own_panel_holds_key(true);
                }
            }
        }

        fn set_main_window_no_activate_click(&self, enabled: bool) {
            let _pool = AutoreleasePool::new();
            // SAFETY: Synchronizes `NSPanel.becomesKeyOnlyIfNeeded` so clicks on history rows in
            // passive/hover-expanded mode never steal keyWindow focus from the paste target.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    set_window_becomes_key_only_if_needed(win, enabled);
                }
            }
        }

        fn configure_custom_shadow_window(&self, phys_shadow_margin: i32, phys_corner_radius: i32) {
            let _pool = AutoreleasePool::new();
            // SAFETY: Preserves Accessory policy and capture protection while disabling native
            // WindowServer shadow and enforcing zero-alpha `[NSColor clearColor]` transparency on
            // the main `NSWindow` so GPUI renders smooth morphing shadows inside the 14pt margin.
            unsafe {
                ensure_accessory_activation_policy();
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    let dpi = nswindow_dpi(win);
                    global_window_chrome().record_main_chrome(
                        phys_shadow_margin,
                        phys_corner_radius,
                        dpi,
                    );
                    apply_transparent_custom_shadow_chrome(win);
                    let (min_w, min_h) = global_window_chrome().main_min_visual_size_logical();
                    apply_window_min_content_size_pts(
                        win,
                        f64::from(min_w),
                        f64::from(min_h),
                        f64::from(CUSTOM_SHADOW_MARGIN_LOGICAL),
                    );
                    apply_collection_behavior_to_nswindow(win, true);
                    preserve_capture_protection_if_enabled(win);
                } else {
                    global_window_chrome().record_main_chrome(
                        phys_shadow_margin,
                        phys_corner_radius,
                        BASE_DPI,
                    );
                }
            }
        }

        fn set_main_window_min_visual_size(&self, min_logical_w: f32, min_logical_h: f32) {
            global_window_chrome().set_main_min_visual_size_logical(min_logical_w, min_logical_h);
            let (outer_w, outer_h) =
                content_min_size_points(min_logical_w, min_logical_h, CUSTOM_SHADOW_MARGIN_LOGICAL);
            let _pool = AutoreleasePool::new();
            // SAFETY: Updates `contentMinSize` on the live main `NSWindow` when present.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::Main) {
                    apply_window_min_content_size_pts(win, outer_w, outer_h, 0.0);
                }
            }
        }

        fn configure_pin_sticker_window(&self) {
            let _pool = AutoreleasePool::new();
            capture_active_window_for_role(WindowRole::PinSticker);
            // SAFETY: Marks the newly active pin-sticker `NSWindow` as floating across all Spaces
            // with zero-alpha clear background and GPUI-owned custom shadow margin.
            unsafe {
                if let Some(win) = resolve_role_window(WindowRole::PinSticker) {
                    apply_transparent_custom_shadow_chrome(win);
                    msg_void1_isize(win, sel(c"setLevel:"), NS_FLOATING_WINDOW_LEVEL);
                    msg_void1_usize(
                        win,
                        sel(c"setCollectionBehavior:"),
                        MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR,
                    );
                }
            }
        }

        fn begin_native_window_drag(&self) {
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

        fn begin_native_window_resize(&self, edge: WindowResizeEdge) {
            let _ = edge;
        }

        fn main_window_visual_rect(&self) -> Option<ScreenRect> {
            let _pool = AutoreleasePool::new();
            // SAFETY: Queries validated main `NSWindow` visual rect inset by its custom shadow margin.
            unsafe {
                let win = resolve_role_window(WindowRole::Main)?;
                Some(main_window_visual_rect_phys(win))
            }
        }

        fn move_main_window_visual_to(&self, phys_visual_x: i32, phys_visual_y: i32) -> bool {
            let _pool = AutoreleasePool::new();
            // SAFETY: Translates main `NSWindow` visual origin while preserving its inner visual size.
            unsafe {
                let Some(win) = resolve_role_window(WindowRole::Main) else {
                    return false;
                };
                let (l, t, r, b) = main_window_visual_rect_phys(win);
                set_main_window_visual_bounds_phys(
                    win,
                    phys_visual_x,
                    phys_visual_y,
                    (r - l).max(24),
                    (b - t).max(24),
                );
                true
            }
        }

        fn apply_main_window_visual_bounds(
            &self,
            phys_vis_x: i32,
            phys_vis_y: i32,
            phys_vis_w: i32,
            phys_vis_h: i32,
            topmost: Option<bool>,
        ) -> bool {
            if let Some(top) = topmost {
                self.set_main_window_topmost(top);
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Atomically repositions and resizes the main `NSWindow` expanded by its
            // target-display custom shadow margin.
            unsafe {
                let Some(win) = resolve_role_window(WindowRole::Main) else {
                    return false;
                };
                set_main_window_visual_bounds_phys(
                    win, phys_vis_x, phys_vis_y, phys_vis_w, phys_vis_h,
                );
                true
            }
        }

        fn predict_clamped_visual_origin(
            &self,
            phys_visual_width: i32,
            phys_visual_height: i32,
            preferred_visual_origin: Option<ScreenPoint>,
            phys_edge_margin: i32,
        ) -> Option<ScreenPoint> {
            let preferred = preferred_visual_origin.or_else(|| self.main_window_visual_origin())?;
            let work = monitor_work_area_at_phys(preferred.0, preferred.1)
                .or_else(|| {
                    let (l, t, r, b) = self.main_window_visual_rect()?;
                    monitor_work_area_at_phys(l + (r - l) / 2, t + (b - t) / 2)
                })
                .or_else(|| {
                    let (cx, cy) = cursor_screen_pos_phys()?;
                    monitor_work_area_at_phys(cx, cy)
                })?;
            Some(clamp_origin_in_work_area(
                work,
                phys_visual_width,
                phys_visual_height,
                preferred,
                phys_edge_margin,
            ))
        }

        fn resize_main_window_clamped(
            &self,
            phys_visual_width: i32,
            phys_visual_height: i32,
            preferred_visual_origin: Option<ScreenPoint>,
            phys_edge_margin: i32,
        ) -> Option<ScreenPoint> {
            let origin = self.predict_clamped_visual_origin(
                phys_visual_width,
                phys_visual_height,
                preferred_visual_origin,
                phys_edge_margin,
            )?;
            if self.apply_main_window_visual_bounds(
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

        fn flush_main_window_paint(&self) {}

        fn begin_atomic_window_transition(
            &self,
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

        fn finish_atomic_window_transition(&self, wait_vsync: bool) {
            let _ = wait_vsync;
        }
    }
}

#[cfg(not(target_os = "macos"))]
impl WindowFrameBackend for MacosWindowFrameBackend {
    fn remember_main_window(&self) {}

    fn reset_main_window(&self) {}

    fn set_main_window_topmost(&self, _topmost: bool) {}

    fn set_main_window_visible(&self, _visible: bool) -> bool {
        false
    }

    fn set_main_window_capture_protection(&self, enabled: bool) -> bool {
        cbx_model::global_window_chrome().set_desired_capture_protection(enabled);
        false
    }

    fn bring_main_window_to_front(&self, _keep_topmost: bool) {}

    fn configure_custom_shadow_window(&self, phys_shadow_margin: i32, phys_corner_radius: i32) {
        cbx_model::global_window_chrome().record_main_chrome(
            phys_shadow_margin,
            phys_corner_radius,
            cbx_model::BASE_DPI,
        );
    }

    fn configure_pin_sticker_window(&self) {}

    fn begin_native_window_drag(&self) {}

    fn begin_native_window_resize(&self, _edge: WindowResizeEdge) {}

    fn main_window_visual_rect(&self) -> Option<ScreenRect> {
        None
    }

    fn move_main_window_visual_to(&self, _phys_visual_x: i32, _phys_visual_y: i32) -> bool {
        false
    }

    fn apply_main_window_visual_bounds(
        &self,
        _phys_vis_x: i32,
        _phys_vis_y: i32,
        _phys_vis_w: i32,
        _phys_vis_h: i32,
        _topmost: Option<bool>,
    ) -> bool {
        false
    }

    fn predict_clamped_visual_origin(
        &self,
        _phys_visual_width: i32,
        _phys_visual_height: i32,
        _preferred_visual_origin: Option<ScreenPoint>,
        _phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        None
    }

    fn resize_main_window_clamped(
        &self,
        _phys_visual_width: i32,
        _phys_visual_height: i32,
        _preferred_visual_origin: Option<ScreenPoint>,
        _phys_edge_margin: i32,
    ) -> Option<ScreenPoint> {
        None
    }

    fn flush_main_window_paint(&self) {}

    fn begin_atomic_window_transition(
        &self,
        _phys_vis_x: i32,
        _phys_vis_y: i32,
        _phys_vis_w: i32,
        _phys_vis_h: i32,
        _flush_before_capture: bool,
    ) -> bool {
        false
    }

    fn finish_atomic_window_transition(&self, _wait_vsync: bool) {}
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

        let backend = MacosWindowFrameBackend::new();
        assert!(!backend.begin_atomic_window_transition(0, 0, 320, 480, false));
    }

    #[test]
    fn content_min_size_points_accounts_for_custom_shadow_margins_across_stages() {
        assert_eq!(content_min_size_points(38.0, 38.0, 14.0), (66.0, 66.0));
        assert_eq!(content_min_size_points(280.0, 320.0, 14.0), (308.0, 348.0));
        assert_eq!(content_min_size_points(560.0, 320.0, 14.0), (588.0, 348.0));
        assert_eq!(content_min_size_points(f32::NAN, -10.0, -5.0), (38.0, 24.0));
    }
}
