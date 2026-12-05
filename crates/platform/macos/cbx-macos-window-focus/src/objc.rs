//! Minimal inlined Objective-C / AppKit / Accessibility / CoreFoundation / CoreGraphics FFI
//! helpers scoped to `cbx-macos-window-focus`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};

pub(crate) const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub(crate) const K_AX_VALUE_TYPE_CGRECT: u32 = 3;

pub(crate) const NS_NORMAL_WINDOW_LEVEL: isize = 0;
pub(crate) const NS_FLOATING_WINDOW_LEVEL: isize = 3;
pub(crate) const NS_STATUS_WINDOW_LEVEL: isize = 25;
pub(crate) const NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;
pub(crate) const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;
pub(crate) const NS_APPLICATION_ACTIVATION_POLICY_ACCESSORY: isize = 1;

pub(crate) const MAIN_WINDOW_HIDDEN_COLLECTION_BEHAVIOR: usize = (1 << 4) | (1 << 1) | (1 << 8);
pub(crate) const MAIN_WINDOW_VISIBLE_COLLECTION_BEHAVIOR: usize = (1 << 4) | (1 << 0) | (1 << 8);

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
    pub(crate) fn CFStringGetTypeID() -> usize;
    pub(crate) fn CFStringGetLength(the_string: *const c_void) -> isize;
    pub(crate) fn CFStringGetCString(
        the_string: *const c_void,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> bool;
    pub(crate) fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    pub(crate) fn CGEventCreate(source: *const c_void) -> *mut c_void;
    pub(crate) fn CGEventGetLocation(event: *const c_void) -> CgPoint;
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

pub(crate) struct CfGuard(*const c_void);

impl CfGuard {
    /// # Safety
    /// `ptr` must be null or an owned CoreFoundation object created under the Create/Copy rule.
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
            // SAFETY: Releases the uniquely owned CoreFoundation reference.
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
    // SAFETY: Non-variadic `(id, SEL) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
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
    // SAFETY: Non-variadic `(id, SEL, id) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_ptr1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Non-variadic `(id, SEL, NSUInteger) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_ptr1_i32(obj: *mut c_void, s: *mut c_void, a1: i32) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Non-variadic `(id, SEL, pid_t) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, i32) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_usize0(obj: *mut c_void, s: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> NSUInteger` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_i32_0(obj: *mut c_void, s: *mut c_void) -> i32 {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> pid_t` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_isize0(obj: *mut c_void, s: *mut c_void) -> isize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> NSInteger` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_f64_0(obj: *mut c_void, s: *mut c_void) -> f64 {
    if obj.is_null() {
        return 0.0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> CGFloat` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_void1_f64(obj: *mut c_void, s: *mut c_void, a1: f64) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL, CGFloat) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, f64) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_bool0(obj: *mut c_void, s: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Non-variadic `(id, SEL) -> BOOL` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

pub(crate) unsafe fn msg_bool1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Non-variadic `(id, SEL, NSUInteger) -> BOOL` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_bool1_isize(obj: *mut c_void, s: *mut c_void, a1: isize) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Non-variadic `(id, SEL, NSInteger) -> BOOL` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

pub(crate) unsafe fn msg_void0(obj: *mut c_void, s: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) };
}

pub(crate) unsafe fn msg_void1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL, id) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_isize(obj: *mut c_void, s: *mut c_void, a1: isize) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL, NSInteger) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, isize) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL, NSUInteger) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void1_bool(obj: *mut c_void, s: *mut c_void, a1: bool) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL, BOOL) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, bool) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) };
}

pub(crate) unsafe fn msg_void4_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
    a3: *mut c_void,
    a4: *mut c_void,
) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Non-variadic `(id, SEL, id, SEL, id, id) -> void` Objective-C message send.
    let f: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1, a2, a3, a4) };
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
        // SAFETY: On aarch64 macOS, struct returns use `objc_msgSend` directly.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> CgRect =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees matching ObjC selector signature.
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
    // SAFETY: Non-variadic ObjC message send for `setFrame:display:animate:`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CgRect, bool, bool) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` is a live `NSWindow*`.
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

pub(crate) unsafe fn nsstring_from_str(text: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(text.replace('\0', "")) else {
        return null_mut();
    };
    // SAFETY: `NSString::stringWithUTF8String:` creates an autoreleased `NSString`.
    unsafe {
        msg_ptr1_ptr(
            cls(c"NSString"),
            sel(c"stringWithUTF8String:"),
            cstr.as_ptr().cast_mut().cast(),
        )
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
    // SAFETY: Creates an owned `CFStringRef` released automatically by `CfGuard`.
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

pub(crate) unsafe fn ensure_accessory_activation_policy() {
    // SAFETY: Keeps ClipboardX in `NSApplicationActivationPolicyAccessory` so no Dock icon lingers.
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
