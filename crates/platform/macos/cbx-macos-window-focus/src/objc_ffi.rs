//! Minimal AppKit, ApplicationServices (AX), CoreGraphics, CoreFoundation, and Objective-C
//! runtime FFI bindings plus multi-display Cocoa coordinate helpers for `cbx-macos-window-focus`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};

use cbx_model::{
    CocoaMultiDisplaySpace, CocoaScreenMetrics, ScreenPoint, ScreenRect, cocoa_rect_to_top_left,
    sanitize_backing_scale, select_work_area_for_point, top_left_to_cocoa_origin,
};

pub(crate) const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
pub(crate) const K_CF_NUMBER_SINT32_TYPE: isize = 3;
pub(crate) const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
pub(crate) const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;
pub(crate) const K_AX_VALUE_TYPE_CGRECT: u32 = 3;
pub(crate) const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
pub(crate) const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;

pub(crate) const NS_FLOATING_WINDOW_LEVEL: isize = 3;
pub(crate) const NS_APPLICATION_ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;
pub(crate) const NS_APPLICATION_ACTIVATION_POLICY_REGULAR: isize = 0;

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
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CgRect;
    pub(crate) fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32)
    -> *const c_void;
    pub(crate) fn CGRectMakeWithDictionaryRepresentation(
        dict: *const c_void,
        rect: *mut CgRect,
    ) -> bool;
}

#[cfg_attr(target_vendor = "apple", link(name = "objc"))]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_msgSend();
    #[cfg(all(target_arch = "x86_64", not(target_arch = "aarch64")))]
    fn objc_msgSend_stret();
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
    let cstr = CString::new(text).ok()?;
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
    // SAFETY: Exact non-variadic ObjC message send returning `CGFloat` (`f64`).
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
    // SAFETY: 16-byte `NSPoint` is returned in registers on both x86_64 and aarch64 macOS.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> CgPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSPoint`.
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

pub(crate) unsafe fn shared_application() -> *mut c_void {
    // SAFETY: Queries `[NSApplication sharedApplication]`.
    unsafe { msg_ptr0(cls(c"NSApplication"), sel(c"sharedApplication")) }
}

pub(crate) unsafe fn shared_workspace() -> *mut c_void {
    // SAFETY: Queries `[NSWorkspace sharedWorkspace]`.
    unsafe { msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace")) }
}

fn primary_display_height_pts() -> f64 {
    // SAFETY: `CGMainDisplayID` and `CGDisplayBounds` are read-only CoreGraphics queries.
    let bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    if bounds.size.height > 1.0 {
        bounds.size.height
    } else {
        1080.0
    }
}

/// Snapshots `(primary_height_pts, CocoaMultiDisplaySpace)` across all active `NSScreen` displays.
pub(crate) fn snapshot_display_space() -> (f64, CocoaMultiDisplaySpace) {
    let _pool = AutoreleasePool::new();
    let mut primary_h = primary_display_height_pts();
    let mut raw_screens = Vec::new();

    // SAFETY: Enumerates `[NSScreen screens]` and reads `frame`, `visibleFrame`, and
    // `backingScaleFactor` for each screen within an active autorelease pool.
    unsafe {
        let screens = msg_ptr0(cls(c"NSScreen"), sel(c"screens"));
        let count = msg_usize0(screens, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let frame_sel = sel(c"frame");
        let vis_sel = sel(c"visibleFrame");
        let scale_sel = sel(c"backingScaleFactor");

        if count > 0 {
            let first = msg_ptr1_usize(screens, obj_at, 0);
            if !first.is_null() {
                let first_frame = msg_rect0(first, frame_sel);
                if first_frame.size.height > 1.0 {
                    primary_h = first_frame.size.height;
                }
            }
        }

        for i in 0..count {
            let scr = msg_ptr1_usize(screens, obj_at, i);
            if scr.is_null() {
                continue;
            }
            let frame = msg_rect0(scr, frame_sel);
            if frame.size.width <= 1.0 || frame.size.height <= 1.0 {
                continue;
            }
            let vf = msg_rect0(scr, vis_sel);
            let visible = if vf.size.width > 1.0 && vf.size.height > 1.0 {
                vf
            } else {
                frame
            };
            let backing_scale = sanitize_backing_scale(msg_f64_0(scr, scale_sel));
            raw_screens.push(CocoaScreenMetrics::from_cocoa_frames(
                primary_h,
                (
                    frame.origin.x,
                    frame.origin.y,
                    frame.size.width,
                    frame.size.height,
                ),
                (
                    visible.origin.x,
                    visible.origin.y,
                    visible.size.width,
                    visible.size.height,
                ),
                backing_scale,
            ));
        }
    }

    (primary_h, CocoaMultiDisplaySpace::new(&raw_screens))
}

/// Converts a bottom-left Cocoa `NSRect` into stitched physical pixels via `CocoaMultiDisplaySpace`.
pub(crate) fn cocoa_frame_to_phys_rect(frame: CgRect) -> ScreenRect {
    let (primary_h, space) = snapshot_display_space();
    let rect_pts = cocoa_rect_to_top_left(
        primary_h,
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    );
    space.rect_pts_to_phys(rect_pts).unwrap_or(rect_pts)
}

/// Converts a stitched physical pixel rectangle into a bottom-left Cocoa `NSRect` via `CocoaMultiDisplaySpace`.
pub(crate) fn phys_rect_to_cocoa(phys_x: i32, phys_y: i32, phys_w: i32, phys_h: i32) -> CgRect {
    let (primary_h, space) = snapshot_display_space();
    let safe_w = phys_w.max(24);
    let safe_h = phys_h.max(24);
    if let Some((cx, cy, cw, ch)) =
        space.rect_phys_to_cocoa_frame(primary_h, phys_x, phys_y, safe_w, safe_h)
    {
        return CgRect {
            origin: CgPoint { x: cx, y: cy },
            size: CgSize {
                width: cw.max(24.0),
                height: ch.max(24.0),
            },
        };
    }

    let (cx, cy) = top_left_to_cocoa_origin(primary_h, phys_x, phys_y, safe_h);
    CgRect {
        origin: CgPoint { x: cx, y: cy },
        size: CgSize {
            width: f64::from(safe_w),
            height: f64::from(safe_h),
        },
    }
}

pub(crate) fn cursor_screen_pos_phys() -> Option<ScreenPoint> {
    let _pool = AutoreleasePool::new();
    let (primary_h, space) = snapshot_display_space();
    // SAFETY: `[NSEvent mouseLocation]` is a read-only class property returning global Cocoa coordinates.
    let loc = unsafe { msg_point0(cls(c"NSEvent"), sel(c"mouseLocation")) };
    let top_left_y = primary_h - loc.y;
    Some(
        space
            .point_pts_to_phys(loc.x, top_left_y)
            .unwrap_or((loc.x.round() as i32, top_left_y.round() as i32)),
    )
}

pub(crate) fn monitor_work_area_at_phys(phys_x: i32, phys_y: i32) -> Option<ScreenRect> {
    let (_, space) = snapshot_display_space();
    space.work_area_at_phys(phys_x, phys_y).or_else(|| {
        let areas = space.all_work_areas_phys();
        select_work_area_for_point(&areas, phys_x, phys_y)
    })
}
