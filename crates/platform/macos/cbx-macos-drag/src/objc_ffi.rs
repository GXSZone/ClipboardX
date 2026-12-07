//! Minimal AppKit, CoreGraphics, and Objective-C runtime FFI bindings for `NSDraggingSession`
//! native drag-out export in `cbx-macos-drag`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;

const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;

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

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
}

#[cfg_attr(target_vendor = "apple", link(name = "objc"))]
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
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_msgSend();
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

pub(crate) fn is_left_mouse_button_down() -> bool {
    // SAFETY: Read-only CoreGraphics primary mouse button query (`0` = left button).
    unsafe { CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 0) }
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
    // SAFETY: Casts `objc_msgSend` to exact non-variadic `(id, SEL) -> id` ABI signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id, SEL) -> id`.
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
    // SAFETY: Exact non-variadic ObjC message send taking one `NSUInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one `NSUInteger` and return `id`.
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
    type MsgPtr3Fn = unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void;
    // SAFETY: Exact non-variadic ObjC message send taking three pointer arguments.
    let f: MsgPtr3Fn = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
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
    // SAFETY: Exact non-variadic ObjC message send returning `NSTimeInterval` (`f64`).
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

pub(crate) unsafe fn msg_point0(obj: *mut c_void, s: *mut c_void) -> CgPoint {
    if obj.is_null() {
        return CgPoint::default();
    }
    // SAFETY: 16-byte `NSPoint` is returned in registers on both x86_64 and aarch64 macOS.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> CgPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSPoint`.
    unsafe { f(obj, s) }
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
    type MakeMouseEventFn = unsafe extern "C" fn(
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
    ) -> *mut c_void;
    // SAFETY: Exact non-variadic signature for `NSEvent +mouseEventWithType:location:...`.
    let make_fn: MakeMouseEventFn = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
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
    // SAFETY: `NSString::stringWithUTF8String:` creates an autoreleased `NSString` from valid UTF-8.
    unsafe {
        let ns_str_cls = cls(c"NSString");
        let s = sel(c"stringWithUTF8String:");
        msg_ptr1_ptr(ns_str_cls, s, cstr.as_ptr().cast_mut().cast())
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
