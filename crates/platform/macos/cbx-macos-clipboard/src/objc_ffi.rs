//! Minimal AppKit `NSPasteboard` Objective-C runtime bindings for `cbx-macos-clipboard`.

use std::ffi::{CStr, c_char, c_void};
use std::ptr::null_mut;

#[cfg_attr(target_vendor = "apple", link(name = "AppKit", kind = "framework"))]
unsafe extern "C" {}

#[cfg_attr(target_vendor = "apple", link(name = "Foundation", kind = "framework"))]
unsafe extern "C" {}

#[cfg_attr(target_vendor = "apple", link(name = "objc"))]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_msgSend();
}

struct AutoreleasePool(*mut c_void);

impl AutoreleasePool {
    fn new() -> Self {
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

unsafe fn cls(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a guaranteed NUL-terminated CStr literal.
    unsafe { objc_getClass(name.as_ptr()) }
}

unsafe fn sel(name: &CStr) -> *mut c_void {
    // SAFETY: `name` is a guaranteed NUL-terminated CStr literal.
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn msg_ptr0(obj: *mut c_void, s: *mut c_void) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Casts `objc_msgSend` to exact non-variadic `(id, SEL) -> id` ABI signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id, SEL) -> id`.
    unsafe { f(obj, s) }
}

unsafe fn msg_ptr1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic ObjC message send taking one `NSUInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one `NSUInteger` and return `id`.
    unsafe { f(obj, s, a1) }
}

unsafe fn msg_usize0(obj: *mut c_void, s: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `NSUInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSUInteger`.
    unsafe { f(obj, s) }
}

unsafe fn msg_isize0(obj: *mut c_void, s: *mut c_void) -> isize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic ObjC message send returning `NSInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSInteger`.
    unsafe { f(obj, s) }
}

unsafe fn nsstring_to_rust(ns_str: *mut c_void) -> Option<String> {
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

pub(crate) fn general_pasteboard_change_count() -> Option<u64> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries `[[NSPasteboard generalPasteboard] changeCount]` (`NSInteger`).
    let count = unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return None;
        }
        msg_isize0(pb, sel(c"changeCount"))
    };
    u64::try_from(count).ok()
}

pub(crate) fn read_general_pasteboard_types() -> Vec<String> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Reads `[NSPasteboard generalPasteboard].types` and copies each `NSString*` UTI
    // inside the active autorelease pool.
    unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return Vec::new();
        }
        let types = msg_ptr0(pb, sel(c"types"));
        let count = msg_usize0(types, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let item = msg_ptr1_usize(types, obj_at, i);
            if let Some(name) = nsstring_to_rust(item) {
                out.push(name);
            }
        }
        out
    }
}
