//! Minimal CoreGraphics, CoreFoundation, and ApplicationServices FFI bindings for
//! `cbx-macos-input` key-state polling, Accessibility trust queries, and synthetic key events.

use std::ffi::c_void;
use std::ptr::null;

use cbx_model::PlatformError;

use crate::{
    K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG,
    K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL, paste_local_events_filter_mask,
};

pub(crate) const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
const K_CG_HID_EVENT_TAP: u32 = 0;

#[cfg_attr(
    target_vendor = "apple",
    link(name = "ApplicationServices", kind = "framework")
)]
unsafe extern "C" {
    pub(crate) fn AXIsProcessTrusted() -> bool;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreFoundation", kind = "framework")
)]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    fn CGEventSourceCreate(state_id: i32) -> *const c_void;
    fn CGEventSourceSetLocalEventsFilterDuringSuppressionState(
        source: *const c_void,
        filter: u32,
        state: u32,
    );
    pub(crate) fn CGEventSourceFlagsState(state_id: i32) -> u64;
    pub(crate) fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    pub(crate) fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

struct CfGuard(*const c_void);

impl CfGuard {
    unsafe fn from_owned(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the CoreFoundation object uniquely owned by this guard.
            unsafe {
                CFRelease(self.0);
            }
            self.0 = null();
        }
    }
}

pub(crate) fn post_key_event(keycode: u16, flags: u64) -> Result<(), PlatformError> {
    // SAFETY: Creates an owned `CGEventSourceRef` (when available) and paired owned `CGEventRef`s
    // for key-down and key-up; every CoreFoundation reference is wrapped in `CfGuard` so
    // `CFRelease` runs unconditionally on all exit paths.
    unsafe {
        let source_raw = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION);
        let source = CfGuard::from_owned(source_raw);
        let source_ptr = if let Some(ref src) = source {
            let filter = paste_local_events_filter_mask();
            CGEventSourceSetLocalEventsFilterDuringSuppressionState(
                src.as_ptr(),
                filter,
                K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL,
            );
            CGEventSourceSetLocalEventsFilterDuringSuppressionState(
                src.as_ptr(),
                filter,
                K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG,
            );
            src.as_ptr()
        } else {
            null()
        };

        let down_raw = CGEventCreateKeyboardEvent(source_ptr, keycode, true);
        let down = CfGuard::from_owned(down_raw.cast());
        let up_raw = CGEventCreateKeyboardEvent(source_ptr, keycode, false);
        let up = CfGuard::from_owned(up_raw.cast());

        let (Some(down), Some(up)) = (down, up) else {
            return Err(PlatformError::InputSimulation(
                "CGEventCreateKeyboardEvent returned null".to_owned(),
            ));
        };

        CGEventSetFlags(down.as_ptr().cast_mut(), flags);
        CGEventSetFlags(up.as_ptr().cast_mut(), flags);
        CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr().cast_mut());
        CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr().cast_mut());
    }
    Ok(())
}
