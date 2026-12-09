//! CoreFoundation RAII ownership (`CfGuard`), ApplicationServices Accessibility (`AXUIElement`),
//! and CoreGraphics display, window-list, input-state, and synthetic keyboard event FFI bindings.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null;

use cbx_model::PlatformError;

use super::objc::CgRect;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL: u32 = 0;
const K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG: u32 = 1;

pub(crate) const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
pub(crate) const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;
pub(crate) const K_AX_VALUE_TYPE_CGRECT: u32 = 3;
pub(crate) const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
pub(crate) const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
pub(crate) const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;

#[cfg_attr(
    target_vendor = "apple",
    link(name = "ApplicationServices", kind = "framework")
)]
unsafe extern "C" {
    static kAXTrustedCheckOptionPrompt: *const c_void;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    pub(crate) fn AXUIElementCreateSystemWide() -> *mut c_void;
    pub(crate) fn AXUIElementCreateApplication(pid: i32) -> *mut c_void;
    pub(crate) fn AXUIElementGetPid(element: *const c_void, pid: *mut i32) -> i32;
    pub(crate) fn AXUIElementCopyAttributeValue(
        element: *mut c_void,
        attribute: *const c_void,
        value: *mut *mut c_void,
    ) -> i32;
    pub(crate) fn AXUIElementCopyParameterizedAttributeValue(
        element: *mut c_void,
        attribute: *const c_void,
        parameter: *const c_void,
        result: *mut *mut c_void,
    ) -> i32;
    pub(crate) fn AXValueGetValue(
        value: *const c_void,
        value_type: u32,
        value_ptr: *mut c_void,
    ) -> bool;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreFoundation", kind = "framework")
)]
unsafe extern "C" {
    static kCFBooleanTrue: *const c_void;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    fn CFRelease(cf: *const c_void);
    pub(crate) fn CFGetTypeID(cf: *const c_void) -> usize;
    pub(crate) fn CFBooleanGetTypeID() -> usize;
    pub(crate) fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    fn CFStringGetTypeID() -> usize;
    fn CFStringGetLength(the_string: *const c_void) -> isize;
    fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    pub(crate) fn CFArrayGetCount(the_array: *const c_void) -> isize;
    pub(crate) fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
    pub(crate) fn CFDictionaryGetValue(
        the_dict: *const c_void,
        key: *const c_void,
    ) -> *const c_void;
    fn CFDictionaryCreate(
        allocator: *const c_void,
        keys: *const *const c_void,
        values: *const *const c_void,
        num_values: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> *const c_void;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    pub(crate) fn CGMainDisplayID() -> u32;
    pub(crate) fn CGDisplayBounds(display: u32) -> CgRect;
    pub(crate) fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32)
    -> *const c_void;
    pub(crate) fn CGRectMakeWithDictionaryRepresentation(
        dict: *const c_void,
        rect: *mut CgRect,
    ) -> bool;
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

/// RAII ownership guard for CoreFoundation objects released via `CFRelease`.
pub(crate) struct CfGuard(*const c_void);

impl CfGuard {
    /// Wraps an owned CoreFoundation reference created under the Create or Copy Rule.
    pub(crate) unsafe fn from_owned(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    pub(crate) fn as_ptr(&self) -> *const c_void {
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

pub(crate) fn cf_str(text: &str) -> Option<CfGuard> {
    let cleaned: String = if text.contains('\0') {
        text.chars().filter(|&c| c != '\0').collect()
    } else {
        text.to_owned()
    };
    let cstr = CString::new(cleaned).ok()?;
    // SAFETY: Creates an owned `CFStringRef` from a valid UTF-8 C string; released by `CfGuard`.
    unsafe {
        let raw = CFStringCreateWithCString(null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        CfGuard::from_owned(raw)
    }
}

pub(crate) fn cfstring_to_rust(cf: *const c_void) -> Option<String> {
    if cf.is_null() {
        return None;
    }
    // SAFETY: Verifies `cf` has `CFString` type ID before copying UTF-8 bytes into a stack buffer.
    unsafe {
        if CFGetTypeID(cf) != CFStringGetTypeID() || CFStringGetLength(cf) <= 0 {
            return None;
        }
        const BUF_LEN: usize = 1024;
        let mut buf = [0u8; BUF_LEN];
        if !CFStringGetCString(
            cf,
            buf.as_mut_ptr().cast::<c_char>(),
            BUF_LEN as isize,
            K_CF_STRING_ENCODING_UTF8,
        ) {
            return None;
        }
        let s = CStr::from_ptr(buf.as_ptr().cast::<c_char>())
            .to_string_lossy()
            .trim()
            .to_owned();
        if s.is_empty() { None } else { Some(s) }
    }
}

pub(crate) fn cfnumber_to_i32(cf: *const c_void) -> Option<i32> {
    if cf.is_null() {
        return None;
    }
    // SAFETY: Verifies `cf` has `CFNumber` type ID before extracting a 32-bit signed integer.
    unsafe {
        if CFGetTypeID(cf) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i32 = 0;
        if CFNumberGetValue(
            cf,
            K_CF_NUMBER_SINT32_TYPE,
            (&mut out as *mut i32).cast::<c_void>(),
        ) {
            Some(out)
        } else {
            None
        }
    }
}

pub(crate) fn is_accessibility_trusted() -> bool {
    // SAFETY: `AXIsProcessTrusted` is a thread-safe read-only ApplicationServices query.
    unsafe { AXIsProcessTrusted() }
}

/// Checks macOS Accessibility trust and asks `ApplicationServices` to display the system
/// Accessibility permission guidance dialog when the process is not yet trusted.
pub(crate) fn request_accessibility_trust_prompt() -> bool {
    if is_accessibility_trusted() {
        return true;
    }
    let fallback_key = cf_str("AXTrustedCheckOptionPrompt");
    // SAFETY: Reads exported CoreFoundation/ApplicationServices constants, builds a 1-entry
    // `CFDictionary` wrapped in `CfGuard` for automatic `CFRelease`, and invokes thread-safe
    // `AXIsProcessTrustedWithOptions` to trigger the native macOS Accessibility prompt.
    unsafe {
        let prompt_key = if !kAXTrustedCheckOptionPrompt.is_null() {
            kAXTrustedCheckOptionPrompt
        } else if let Some(ref fb) = fallback_key {
            fb.as_ptr()
        } else {
            return false;
        };
        if kCFBooleanTrue.is_null() {
            return false;
        }
        let keys = [prompt_key];
        let values = [kCFBooleanTrue];
        let dict_raw = CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            (&raw const kCFTypeDictionaryKeyCallBacks).cast::<c_void>(),
            (&raw const kCFTypeDictionaryValueCallBacks).cast::<c_void>(),
        );
        let Some(dict) = CfGuard::from_owned(dict_raw) else {
            return false;
        };
        AXIsProcessTrustedWithOptions(dict.as_ptr())
    }
}

pub(crate) fn is_left_mouse_button_down() -> bool {
    // SAFETY: Read-only CoreGraphics primary mouse button query (`0` = left button).
    unsafe { CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 0) }
}

pub(crate) fn post_key_event(
    keycode: u16,
    flags: u64,
    local_filter_mask: u32,
) -> Result<(), PlatformError> {
    // SAFETY: Creates an owned `CGEventSourceRef` (when available) and paired owned `CGEventRef`s
    // for key-down and key-up; every CoreFoundation reference is wrapped in `CfGuard` so
    // `CFRelease` runs unconditionally on all exit paths.
    unsafe {
        let source_raw = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION);
        let source = CfGuard::from_owned(source_raw);
        let source_ptr = if let Some(ref src) = source {
            CGEventSourceSetLocalEventsFilterDuringSuppressionState(
                src.as_ptr(),
                local_filter_mask,
                K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL,
            );
            CGEventSourceSetLocalEventsFilterDuringSuppressionState(
                src.as_ptr(),
                local_filter_mask,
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
