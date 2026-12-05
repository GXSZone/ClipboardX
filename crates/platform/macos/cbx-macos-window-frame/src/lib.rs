#![allow(unsafe_code)]

//! macOS AppKit `NSWindow` borderless chrome, `NSVisualEffectView` vibrancy, rounded corners,
//! `NSStatusWindowLevel` fullscreen Spaces z-order, `NSWindowSharingNone` capture exclusion,
//! `NSApplicationActivationPolicyAccessory` enforcement, and clamped screen geometry.

mod cocoa_space;

#[cfg(target_os = "macos")]
mod chrome;
#[cfg(target_os = "macos")]
mod objc;

#[cfg(not(target_os = "macos"))]
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
#[cfg(not(target_os = "macos"))]
use cbx_plat_window_frame::clamp_rect_to_work_area;
use cbx_plat_window_frame::{WindowFrameBackend, WindowResizeBounds, WindowResizeEdge};

pub use cocoa_space::{
    CocoaMultiDisplaySpace, CocoaScreenMetrics, cocoa_rect_to_top_left, sanitize_backing_scale,
    top_left_to_cocoa_origin,
};

/// `NSNormalWindowLevel` (`0`).
pub const NS_NORMAL_WINDOW_LEVEL: isize = 0;
/// `NSFloatingWindowLevel` (`3`).
pub const NS_FLOATING_WINDOW_LEVEL: isize = 3;
/// `NSStatusWindowLevel` (`25`): floats reliably above standard windows and fullscreen overlays.
pub const NS_STATUS_WINDOW_LEVEL: isize = 25;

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
/// `NSWindowSharingReadOnly` (`1`): standard macOS window sharing mode.
pub const NS_WINDOW_SHARING_READ_ONLY: usize = 1;

/// `NSVisualEffectMaterialHUDWindow` (`13`): translucent HUD glass material.
pub const NS_VISUAL_EFFECT_MATERIAL_HUD_WINDOW: isize = 13;
/// `NSVisualEffectBlendingModeBehindWindow` (`0`).
pub const NS_VISUAL_EFFECT_BLENDING_BEHIND_WINDOW: isize = 0;
/// `NSVisualEffectStateActive` (`1`).
pub const NS_VISUAL_EFFECT_STATE_ACTIVE: isize = 1;

/// Collection behavior applied while the main panel is hidden.
///
/// Uses `MOVE_TO_ACTIVE_SPACE` rather than `CAN_JOIN_ALL_SPACES` so reopening on another monitor
/// or fullscreen Space moves cleanly onto the active Space instead of remaining pinned elsewhere.
pub const MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR: usize = NS_WINDOW_COLLECTION_BEHAVIOR_STATIONARY
    | NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE
    | NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY;

/// Collection behavior applied while the main panel is visible.
///
/// Joins all Spaces as a stationary fullscreen auxiliary overlay so the panel stays above
/// fullscreen applications and external monitors.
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

/// macOS Cocoa window-frame and geometry backend.
#[derive(Debug, Default)]
pub struct MacosWindowFrameBackend {
    main_ns_window: AtomicUsize,
    desired_capture_protection: AtomicBool,
}

impl MacosWindowFrameBackend {
    pub const fn new() -> Self {
        Self {
            main_ns_window: AtomicUsize::new(0),
            desired_capture_protection: AtomicBool::new(false),
        }
    }

    /// Ensures the macOS application keeps `NSApplicationActivationPolicyAccessory` so it stays
    /// in the menu bar without displaying a Dock icon.
    pub fn hide_from_taskbar(&self) {
        #[cfg(target_os = "macos")]
        chrome::hide_from_taskbar();
    }
}

impl WindowFrameBackend for MacosWindowFrameBackend {
    fn remember_main_window(&self) -> Option<NativeWindowHandle> {
        #[cfg(target_os = "macos")]
        {
            chrome::remember_main_window(&self.main_ns_window, &self.desired_capture_protection)
        }
        #[cfg(not(target_os = "macos"))]
        {
            NativeWindowHandle::new(self.main_ns_window.load(Ordering::Acquire))
        }
    }

    fn reset_main_window(&self) {
        #[cfg(target_os = "macos")]
        {
            chrome::reset_main_window(&self.main_ns_window, &self.desired_capture_protection);
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.main_ns_window.store(0, Ordering::Release);
        }
    }

    fn configure_shadow_frame(
        &self,
        handle: Option<NativeWindowHandle>,
        _phys_shadow_margin: i32,
        phys_corner_radius: i32,
    ) {
        #[cfg(target_os = "macos")]
        {
            chrome::configure_shadow_frame(
                &self.main_ns_window,
                &self.desired_capture_protection,
                handle,
                phys_corner_radius,
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = phys_corner_radius;
            if let Some(h) = handle {
                self.main_ns_window.store(h.raw(), Ordering::Release);
            }
        }
    }

    fn set_topmost(&self, handle: Option<NativeWindowHandle>, topmost: bool) {
        #[cfg(target_os = "macos")]
        {
            chrome::set_topmost(
                &self.main_ns_window,
                &self.desired_capture_protection,
                handle,
                topmost,
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (handle, topmost);
        }
    }

    fn set_capture_protection(&self, handle: Option<NativeWindowHandle>, enabled: bool) -> bool {
        #[cfg(target_os = "macos")]
        {
            chrome::set_capture_protection(
                &self.main_ns_window,
                &self.desired_capture_protection,
                handle,
                enabled,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.desired_capture_protection
                .store(enabled, Ordering::Release);
            handle.is_some() || self.main_ns_window.load(Ordering::Acquire) != 0
        }
    }

    fn set_resize_bounds(&self, bounds: WindowResizeBounds) {
        #[cfg(target_os = "macos")]
        {
            chrome::set_resize_bounds(&self.main_ns_window, bounds);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = bounds;
        }
    }

    fn begin_native_drag(&self) {
        #[cfg(target_os = "macos")]
        {
            chrome::begin_native_drag(&self.main_ns_window);
        }
    }

    fn begin_native_resize(&self, edge: WindowResizeEdge) {
        let _ = edge;
    }

    fn visual_rect(&self) -> Option<PhysicalRect> {
        #[cfg(target_os = "macos")]
        {
            chrome::visual_rect(&self.main_ns_window)
        }
        #[cfg(not(target_os = "macos"))]
        {
            None
        }
    }

    fn move_visual_to(&self, x: i32, y: i32) -> bool {
        #[cfg(target_os = "macos")]
        {
            chrome::move_visual_to(&self.main_ns_window, x, y)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (x, y);
            false
        }
    }

    fn apply_visual_bounds(&self, rect: PhysicalRect, topmost: Option<bool>) -> bool {
        #[cfg(target_os = "macos")]
        {
            chrome::apply_visual_bounds(
                &self.main_ns_window,
                &self.desired_capture_protection,
                rect,
                topmost,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (rect, topmost);
            false
        }
    }

    fn resize_clamped(
        &self,
        width: i32,
        height: i32,
        preferred_origin: Option<PhysicalPoint>,
        edge_margin: i32,
    ) -> Option<PhysicalPoint> {
        #[cfg(target_os = "macos")]
        {
            chrome::resize_clamped(
                &self.main_ns_window,
                &self.desired_capture_protection,
                width,
                height,
                preferred_origin,
                edge_margin,
            )
        }
        #[cfg(not(target_os = "macos"))]
        {
            let origin = preferred_origin?;
            let work = PhysicalRect::new(0, 0, 1920, 1080);
            Some(clamp_rect_to_work_area(
                PhysicalRect::new(origin.x, origin.y, width, height),
                work,
                edge_margin,
            ))
        }
    }

    fn begin_atomic_transition(&self, _target: PhysicalRect, _flush_before_capture: bool) -> bool {
        false
    }

    fn finish_atomic_transition(&self, _wait_vsync: bool) {}

    fn flush_paint(&self) {
        #[cfg(target_os = "macos")]
        {
            chrome::flush_paint(&self.main_ns_window);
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
    fn space_collection_behavior_never_combines_mutually_exclusive_flags() {
        let hidden = main_window_collection_behavior(false);
        let visible = main_window_collection_behavior(true);
        assert_eq!(hidden, MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR);
        assert_eq!(visible, MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR);
        assert_ne!(
            hidden & NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE,
            0
        );
        assert_eq!(
            hidden & NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES,
            0
        );
        assert_ne!(
            visible & NS_WINDOW_COLLECTION_BEHAVIOR_CAN_JOIN_ALL_SPACES,
            0
        );
        assert_eq!(
            visible & NS_WINDOW_COLLECTION_BEHAVIOR_MOVE_TO_ACTIVE_SPACE,
            0
        );
        assert_ne!(
            visible & NS_WINDOW_COLLECTION_BEHAVIOR_FULL_SCREEN_AUXILIARY,
            0
        );
    }

    #[test]
    fn clamp_fallback_keeps_window_inside_default_work_area() {
        let work = PhysicalRect::new(0, 0, 1920, 1080);
        let clamped_origin = cbx_plat_window_frame::clamp_rect_to_work_area(
            PhysicalRect::new(1850, 900, 340, 460),
            work,
            12,
        );
        assert_eq!(clamped_origin.x, 1920 - 12 - 340);
        assert_eq!(clamped_origin.y, 1080 - 12 - 460);

        let backend = MacosWindowFrameBackend::new();
        let res = backend.resize_clamped(340, 460, Some(PhysicalPoint { x: 1850, y: 900 }), 12);
        #[cfg(target_os = "macos")]
        assert!(res.is_none());
        #[cfg(not(target_os = "macos"))]
        assert_eq!(res, Some(clamped_origin));
    }
}
