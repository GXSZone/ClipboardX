//! Direct C ABI framework links, Objective-C runtime message-send bridges, and RAII guards
//! shared across macOS backend modules.
//!
//! Explicitly links `AppKit`, `Foundation`, `CoreGraphics`, `CoreFoundation`,
//! `ApplicationServices`, and `libobjc`, with architecture-correct struct-return dispatch
//! (`objc_msgSend_stret` on `x86_64` vs. `objc_msgSend` on `aarch64`).

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};

pub(crate) const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
pub(crate) const K_CG_HID_EVENT_TAP: u32 = 0;
pub(crate) const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
pub(crate) const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
pub(crate) const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
pub(crate) const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub(crate) const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
pub(crate) const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;
pub(crate) const K_AX_VALUE_TYPE_CGRECT: u32 = 3;
pub(crate) const K_SEC_CS_DEFAULT_FLAGS: u32 = 0;
pub(crate) const K_SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;
pub(crate) const ERR_SEC_SUCCESS: i32 = 0;

pub(crate) const NS_NORMAL_WINDOW_LEVEL: isize = 0;
pub(crate) const NS_FLOATING_WINDOW_LEVEL: isize = 3;
pub(crate) const NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;
pub(crate) const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
pub(crate) const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CgPoint {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CgSize {
    pub(crate) width: f64,
    pub(crate) height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CgRect {
    pub(crate) origin: CgPoint,
    pub(crate) size: CgSize,
}

#[cfg_attr(target_vendor = "apple", link(name = "AppKit", kind = "framework"))]
unsafe extern "C" {}

#[cfg_attr(target_vendor = "apple", link(name = "Foundation", kind = "framework"))]
unsafe extern "C" {}

#[cfg_attr(target_vendor = "apple", link(name = "Carbon", kind = "framework"))]
unsafe extern "C" {
    pub(crate) fn IsSecureEventInputEnabled() -> u8;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "ApplicationServices", kind = "framework")
)]
unsafe extern "C" {
    pub(crate) fn AXIsProcessTrusted() -> bool;
    pub(crate) fn AXUIElementCreateSystemWide() -> *mut c_void;
    pub(crate) fn AXUIElementCreateApplication(pid: i32) -> *mut c_void;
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
    pub(crate) fn CFRelease(cf: *const c_void);
    pub(crate) fn CFGetTypeID(cf: *const c_void) -> usize;
    pub(crate) fn CFBooleanGetTypeID() -> usize;
    pub(crate) fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    pub(crate) fn CFStringGetTypeID() -> usize;
    pub(crate) fn CFStringGetLength(the_string: *const c_void) -> isize;
    pub(crate) fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    pub(crate) fn CFDictionaryGetValue(
        the_dict: *const c_void,
        key: *const c_void,
    ) -> *const c_void;
    pub(crate) fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
    pub(crate) fn CFUserNotificationDisplayAlert(
        timeout: f64,
        flags: usize,
        icon_url: *const c_void,
        sound_url: *const c_void,
        localization_url: *const c_void,
        title: *const c_void,
        message: *const c_void,
        default_button: *const c_void,
        alternate_button: *const c_void,
        other_button: *const c_void,
        response: *mut usize,
    ) -> i32;
}

#[cfg_attr(target_vendor = "apple", link(name = "Security", kind = "framework"))]
unsafe extern "C" {
    pub(crate) static kSecCodeInfoTeamIdentifier: *const c_void;
    pub(crate) fn SecCodeCopySelf(flags: u32, self_code: *mut *const c_void) -> i32;
    pub(crate) fn SecCodeCopyStaticCode(
        code: *const c_void,
        flags: u32,
        static_code: *mut *const c_void,
    ) -> i32;
    pub(crate) fn SecCodeCopySigningInformation(
        code: *const c_void,
        flags: u32,
        information: *mut *const c_void,
    ) -> i32;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    pub(crate) fn CGEventCreate(source: *const c_void) -> *mut c_void;
    pub(crate) fn CGEventGetLocation(event: *const c_void) -> CgPoint;
    pub(crate) fn CGEventSourceCreate(state_id: i32) -> *const c_void;
    pub(crate) fn CGEventSourceSetLocalEventsFilterDuringSuppressionState(
        source: *const c_void,
        filter: u32,
        state: u32,
    );
    pub(crate) fn CGEventSourceFlagsState(state_id: i32) -> u64;
    pub(crate) fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    pub(crate) fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    pub(crate) fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    pub(crate) fn CGEventSetFlags(event: *mut c_void, flags: u64);
    pub(crate) fn CGEventPost(tap: u32, event: *mut c_void);
    pub(crate) fn CGMainDisplayID() -> u32;
    pub(crate) fn CGDisplayBounds(display: u32) -> CgRect;
}

#[link(name = "objc")]
unsafe extern "C" {
    pub(crate) fn objc_getClass(name: *const c_char) -> *mut c_void;
    pub(crate) fn sel_registerName(name: *const c_char) -> *mut c_void;
    pub(crate) fn objc_allocateClassPair(
        superclass: *mut c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    pub(crate) fn objc_registerClassPair(cls: *mut c_void);
    pub(crate) fn class_addMethod(
        cls: *mut c_void,
        name: *mut c_void,
        imp: *const c_void,
        types: *const c_char,
    ) -> bool;
    pub(crate) fn objc_autoreleasePoolPush() -> *mut c_void;
    pub(crate) fn objc_autoreleasePoolPop(pool: *mut c_void);
    pub(crate) fn objc_msgSend();
    #[cfg(all(target_arch = "x86_64", not(target_arch = "aarch64")))]
    pub(crate) fn objc_msgSend_stret();
}

/// RAII Objective-C autorelease pool guard pairing push and pop on the current thread.
pub(crate) struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    pub(crate) fn new() -> Self {
        // SAFETY: Pairs `objc_autoreleasePoolPush` with `objc_autoreleasePoolPop` on drop.
        Self(unsafe { objc_autoreleasePoolPush() })
    }
}

impl Drop for AutoreleasePool {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the pool created on this thread in `AutoreleasePool::new`.
            unsafe {
                objc_autoreleasePoolPop(self.0);
            }
            self.0 = null_mut();
        }
    }
}

/// RAII ownership guard for CoreFoundation objects released via `CFRelease`.
pub(crate) struct CfGuard(*const c_void);

impl CfGuard {
    /// Takes ownership of a non-null CoreFoundation object reference.
    ///
    /// # Safety
    /// `ptr` must either be null or a valid CoreFoundation object reference owned by the caller
    /// (created via a CoreFoundation `Create` or `Copy` rule).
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

pub(crate) unsafe fn cls(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a guaranteed NUL-terminated CStr literal.
    unsafe { objc_getClass(name.as_ptr()) }
}

pub(crate) unsafe fn sel(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a guaranteed NUL-terminated CStr literal.
    unsafe { sel_registerName(name.as_ptr()) }
}

pub(crate) unsafe fn msg_ptr0(obj: *mut c_void, s: *mut c_void) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Casts `objc_msgSend` to exact non-variadic 0-arg `(id, SEL) -> id` ABI signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match the `(id, SEL) -> id` selector signature.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_ptr1_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic ObjC message send taking one pointer argument.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one pointer argument and return `id`.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_ptr1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic ObjC message send taking one `NSUInteger` (`usize`).
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one `NSUInteger` and return `id`.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_ptr1_i32(obj: *mut c_void, s: *mut c_void, a1: i32) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic ObjC message send taking one `pid_t` (`i32`).
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one `i32` and return `id`.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_ptr3_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
    a3: *mut c_void,
) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic ObjC message send taking three pointer arguments.
    let f: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept three pointer arguments and return `id`.
    unsafe { f(obj, s, a1, a2, a3) }
}

pub(crate) unsafe fn msg_usize0(obj: *mut c_void, s: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `NSUInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSUInteger`.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_i32_0(obj: *mut c_void, s: *mut c_void) -> i32 {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `pid_t` (`i32`).
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `i32`.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_isize0(obj: *mut c_void, s: *mut c_void) -> isize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `NSInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSInteger`.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_f64_0(obj: *mut c_void, s: *mut c_void) -> f64 {
    if obj.is_null() {
        return 0.0;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `CGFloat`/`NSTimeInterval` (`f64`).
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `f64`.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_bool0(obj: *mut c_void, s: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `BOOL`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `BOOL`.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_bool1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Exact non-variadic ObjC message send `(NSUInteger) -> BOOL`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(NSUInteger) -> BOOL`.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_bool1_isize(obj: *mut c_void, s: *mut c_void, a1: isize) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Exact non-variadic ObjC message send `(NSInteger) -> BOOL`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(NSInteger) -> BOOL`.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_bool2_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Exact non-variadic ObjC message send `(id, id) -> BOOL`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id, id) -> BOOL`.
    unsafe { f(obj, s, a1, a2) }
}

pub(crate) unsafe fn msg_void0(obj: *mut c_void, s: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send `() -> void`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `() -> void`.
    unsafe { f(obj, s) };
}

pub(crate) unsafe fn msg_void1_f64(obj: *mut c_void, s: *mut c_void, a1: f64) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send `(CGFloat) -> void`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(CGFloat) -> void`.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send `(id) -> void`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id) -> void`.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_isize(obj: *mut c_void, s: *mut c_void, a1: isize) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send `(NSInteger) -> void`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(NSInteger) -> void`.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send `(NSUInteger) -> void`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(NSUInteger) -> void`.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_bool(obj: *mut c_void, s: *mut c_void, a1: bool) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send `(BOOL) -> void`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, bool) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(BOOL) -> void`.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_point0(obj: *mut c_void, s: *mut c_void) -> CgPoint {
    if obj.is_null() {
        return CgPoint::default();
    }
    // SAFETY: 16-byte `NSPoint`/`CGPoint` is returned in registers on both x86_64 and aarch64 macOS.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> CgPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSPoint`/`CGPoint`.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_rect0(obj: *mut c_void, s: *mut c_void) -> CgRect {
    if obj.is_null() {
        return CgRect::default();
    }
    #[cfg(all(target_arch = "x86_64", not(target_arch = "aarch64")))]
    {
        let mut out = CgRect::default();
        // SAFETY: On x86_64 macOS, 32-byte `NSRect` struct returns require `objc_msgSend_stret`.
        let f: unsafe extern "C" fn(*mut CgRect, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const c_void) };
        // SAFETY: `out` is valid writable storage matching `NSRect` layout.
        unsafe { f(&mut out, obj, s) };
        out
    }
    #[cfg(any(target_arch = "aarch64", not(target_arch = "x86_64")))]
    {
        // SAFETY: On aarch64 macOS, all struct returns use `objc_msgSend` directly.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> CgRect =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees `obj` and `s` return `NSRect`.
        unsafe { f(obj, s) }
    }
}

pub(crate) unsafe fn msg_void_set_frame(
    obj: *mut c_void,
    frame: CgRect,
    display: bool,
    animate: bool,
) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send for `setFrame:display:animate:`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CgRect, bool, bool) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` is a live `NSWindow` instance.
    unsafe {
        f(
            obj,
            sel(c"setFrame:display:animate:"),
            frame,
            display,
            animate,
        );
    }
}

pub(crate) unsafe fn msg_convert_point(
    view: *mut c_void,
    s: *mut c_void,
    pt: CgPoint,
    from_view: *mut c_void,
) -> CgPoint {
    if view.is_null() {
        return pt;
    }
    // SAFETY: Exact non-variadic ObjC message send for `convertPoint:fromView:`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CgPoint, *mut c_void) -> CgPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `view` is a live `NSView` and `s` is `convertPoint:fromView:`.
    unsafe { f(view, s, pt, from_view) }
}

pub(crate) unsafe fn msg_set_dragging_frame(
    item: *mut c_void,
    s: *mut c_void,
    rect: CgRect,
    contents: *mut c_void,
) {
    if item.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic ObjC message send for `setDraggingFrame:contents:`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CgRect, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `item` is a live `NSDraggingItem`.
    unsafe { f(item, s, rect, contents) };
}

pub(crate) unsafe fn msg_make_mouse_event(
    nsevent_cls: *mut c_void,
    event_type: usize,
    location: CgPoint,
    timestamp: f64,
    window_number: isize,
) -> *mut c_void {
    if nsevent_cls.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic signature for `NSEvent +mouseEventWithType:location:...`.
    let make_fn: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        usize,
        CgPoint,
        usize,
        f64,
        isize,
        *mut c_void,
        isize,
        isize,
        f32,
    ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Invokes `NSEvent` factory class method within an active autorelease pool.
    unsafe {
        let make_sel = sel(
            c"mouseEventWithType:location:modifierFlags:timestamp:windowNumber:context:eventNumber:clickCount:pressure:",
        );
        make_fn(
            nsevent_cls,
            make_sel,
            event_type,
            location,
            0,
            timestamp,
            window_number,
            null_mut(),
            0,
            1,
            1.0,
        )
    }
}

pub(crate) unsafe fn nsstring_from_str(text: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(text.replace('\0', "")) else {
        return null_mut();
    };
    // SAFETY: `NSString::stringWithUTF8String:` creates an autoreleased NSString from valid UTF-8.
    unsafe {
        let ns_str_cls = cls(c"NSString");
        let s = sel(c"stringWithUTF8String:");
        msg_ptr1_ptr(ns_str_cls, s, cstr.as_ptr().cast_mut().cast())
    }
}

pub(crate) unsafe fn nsstring_to_rust(ns_str: *mut c_void) -> Option<String> {
    if ns_str.is_null() {
        return None;
    }
    // SAFETY: `UTF8String` returns a NUL-terminated UTF-8 C string owned by the autorelease pool.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `ns_str` is a valid `NSString*`.
    let ptr = unsafe { f(ns_str, sel(c"UTF8String")) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is a valid NUL-terminated UTF-8 pointer returned by `NSString::UTF8String`.
    let s = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .trim()
        .to_owned();
    if s.is_empty() { None } else { Some(s) }
}

pub(crate) fn cf_str(text: &str) -> Option<CfGuard> {
    let cstr = CString::new(text).ok()?;
    // SAFETY: Creates an owned `CFStringRef` from valid UTF-8 C string; released by `CfGuard`.
    unsafe {
        let raw = CFStringCreateWithCString(null(), cstr.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        CfGuard::from_owned(raw)
    }
}

pub(crate) unsafe fn shared_application() -> *mut c_void {
    // SAFETY: Queries `[NSApplication sharedApplication]`.
    unsafe { msg_ptr0(cls(c"NSApplication"), sel(c"sharedApplication")) }
}

pub(crate) unsafe fn shared_workspace() -> *mut c_void {
    // SAFETY: Queries `[NSWorkspace sharedWorkspace]`.
    unsafe { msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace")) }
}

/// Keeps ClipboardX in `NSApplicationActivationPolicyAccessory` (`1`) so it lives cleanly
/// in the macOS menu bar without leaving an unresponsive Dock icon when windows hide.
pub(crate) unsafe fn ensure_accessory_activation_policy() {
    // SAFETY: Queries and updates `NSApplication.activationPolicy` on the running app instance.
    unsafe {
        let app = shared_application();
        if !app.is_null()
            && msg_isize0(app, sel(c"activationPolicy"))
                != NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY
        {
            let _ = msg_bool1_isize(
                app,
                sel(c"setActivationPolicy:"),
                NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY,
            );
        }
    }
}
