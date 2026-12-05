//! Minimal inlined AppKit / CoreGraphics / Accessibility FFI implementation for
//! `cbx-macos-display`.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::MonitorWorkArea;

use crate::space::{
    CocoaMultiDisplaySpace, CocoaScreenMetrics, cocoa_rect_to_top_left, rect_covers_display,
    sanitize_backing_scale,
};

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_AX_VALUE_TYPE_CGPOINT: u32 = 1;
const K_AX_VALUE_TYPE_CGSIZE: u32 = 2;
const FULLSCREEN_CACHE_TTL: Duration = Duration::from_millis(250);

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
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
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CgPoint;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CgRect;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "ApplicationServices", kind = "framework")
)]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> *mut c_void;
    fn AXUIElementCopyAttributeValue(
        element: *mut c_void,
        attribute: *const c_void,
        value: *mut *mut c_void,
    ) -> i32;
    fn AXValueGetValue(value: *const c_void, value_type: u32, value_ptr: *mut c_void) -> bool;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreFoundation", kind = "framework")
)]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(boolean: *const c_void) -> bool;
    fn CFStringCreateWithCString(
        alloc: *const c_void,
        c_str: *const c_char,
        encoding: u32,
    ) -> *const c_void;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_msgSend();
    #[cfg(all(target_arch = "x86_64", not(target_arch = "aarch64")))]
    fn objc_msgSend_stret();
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
            // SAFETY: Releases the autorelease pool pushed in `AutoreleasePool::new`.
            unsafe {
                objc_autoreleasePoolPop(self.0);
            }
            self.0 = null_mut();
        }
    }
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
            // SAFETY: Releases the uniquely owned CoreFoundation reference.
            unsafe {
                CFRelease(self.0);
            }
            self.0 = null();
        }
    }
}

fn cf_str(text: &str) -> Option<CfGuard> {
    let cstr = CString::new(text).ok()?;
    // SAFETY: Creates an owned `CFStringRef` released automatically by `CfGuard`.
    unsafe {
        CfGuard::from_owned(CFStringCreateWithCString(
            null(),
            cstr.as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        ))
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
    // SAFETY: Non-variadic `(id, SEL) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_ptr1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Non-variadic `(id, SEL, NSUInteger) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
}

unsafe fn msg_usize0(obj: *mut c_void, s: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> NSUInteger` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_i32_0(obj: *mut c_void, s: *mut c_void) -> i32 {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> pid_t` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> i32 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_f64_0(obj: *mut c_void, s: *mut c_void) -> f64 {
    if obj.is_null() {
        return 0.0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> CGFloat` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> f64 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_bool0(obj: *mut c_void, s: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Non-variadic `(id, SEL) -> BOOL` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_rect0(obj: *mut c_void, s: *mut c_void) -> CgRect {
    if obj.is_null() {
        return CgRect::default();
    }
    #[cfg(all(target_arch = "x86_64", not(target_arch = "aarch64")))]
    {
        let mut out = CgRect::default();
        // SAFETY: On x86_64 macOS, 32-byte `NSRect` struct returns require `objc_msgSend_stret`.
        let f: unsafe extern "C" fn(*mut CgRect, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend_stret as *const c_void) };
        // SAFETY: `out` is valid writable storage matching `NSRect`.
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

fn primary_display_height_pts() -> f64 {
    // SAFETY: `CGMainDisplayID` and `CGDisplayBounds` are read-only CoreGraphics queries.
    let bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
    if bounds.size.height > 1.0 {
        bounds.size.height
    } else {
        1080.0
    }
}

fn snapshot_display_space() -> (f64, CocoaMultiDisplaySpace) {
    let _pool = AutoreleasePool::new();
    let mut primary_h = primary_display_height_pts();
    let mut raw_screens = Vec::new();

    // SAFETY: Enumerates `[NSScreen screens]` and reads frame, visibleFrame, and backingScaleFactor.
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
                i == 0,
            ));
        }
    }

    (primary_h, CocoaMultiDisplaySpace::new(&raw_screens))
}

pub(crate) fn cursor_screen_pos() -> Option<PhysicalPoint> {
    // SAFETY: `CGEventCreate(NULL)` creates an owned event carrying global cursor coordinates.
    let ev = unsafe { CGEventCreate(null()) };
    // SAFETY: `ev` is newly created under the CoreFoundation Create Rule.
    let guard = unsafe { CfGuard::from_owned(ev.cast()) }?;
    // SAFETY: `guard.as_ptr()` is a valid live `CGEventRef`.
    let loc = unsafe { CGEventGetLocation(guard.as_ptr()) };
    let (_, space) = snapshot_display_space();
    Some(
        space
            .point_pts_to_phys(loc.x, loc.y)
            .unwrap_or(PhysicalPoint {
                x: loc.x.round() as i32,
                y: loc.y.round() as i32,
            }),
    )
}

pub(crate) fn main_window_work_area() -> Option<PhysicalRect> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Locates `[NSApp keyWindow]`, `[NSApp mainWindow]`, or first visible window and reads its frame.
    let frame = unsafe {
        let app = msg_ptr0(cls(c"NSApplication"), sel(c"sharedApplication"));
        let mut win = msg_ptr0(app, sel(c"keyWindow"));
        if win.is_null() {
            win = msg_ptr0(app, sel(c"mainWindow"));
        }
        if win.is_null() {
            let windows = msg_ptr0(app, sel(c"windows"));
            let count = msg_usize0(windows, sel(c"count"));
            let obj_at = sel(c"objectAtIndex:");
            let is_vis = sel(c"isVisible");
            for i in 0..count {
                let cand = msg_ptr1_usize(windows, obj_at, i);
                if !cand.is_null() && msg_bool0(cand, is_vis) {
                    win = cand;
                    break;
                }
            }
        }
        if win.is_null() {
            return None;
        }
        msg_rect0(win, sel(c"frame"))
    };
    let (primary_h, space) = snapshot_display_space();
    let rect_pts = cocoa_rect_to_top_left(
        primary_h,
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    );
    let phys = space.rect_pts_to_phys(rect_pts).unwrap_or(rect_pts);
    space.work_area_at_phys(phys.x + phys.width / 2, phys.y + phys.height / 2)
}

pub(crate) fn cursor_monitor_work_area() -> Option<PhysicalRect> {
    let pos = cursor_screen_pos()?;
    work_area_at(pos.x, pos.y)
}

pub(crate) fn work_area_at(phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
    snapshot_display_space().1.work_area_at_phys(phys_x, phys_y)
}

pub(crate) fn all_monitor_work_areas() -> Vec<MonitorWorkArea> {
    snapshot_display_space().1.all_monitor_work_areas()
}

fn probe_fullscreen_uncached() -> bool {
    let self_pid = std::process::id() as i32;
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries `[NSWorkspace sharedWorkspace].frontmostApplication.processIdentifier`.
    let pid = unsafe {
        let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
        let app = msg_ptr0(ws, sel(c"frontmostApplication"));
        if app.is_null() {
            return false;
        }
        msg_i32_0(app, sel(c"processIdentifier"))
    };
    // SAFETY: `AXIsProcessTrusted` is a thread-safe Accessibility status check.
    if pid <= 0 || pid == self_pid || !unsafe { AXIsProcessTrusted() } {
        return false;
    }

    let Some(attr_focused) = cf_str("AXFocusedWindow") else {
        return false;
    };
    // SAFETY: Queries `AXFocusedWindow`, `AXFullScreen`, and fallback `AXPosition`/`AXSize`.
    let win_guard = unsafe {
        let app_ax = AXUIElementCreateApplication(pid);
        let Some(app_guard) = CfGuard::from_owned(app_ax.cast()) else {
            return false;
        };
        let mut win_raw: *mut c_void = null_mut();
        if AXUIElementCopyAttributeValue(
            app_guard.as_ptr().cast_mut(),
            attr_focused.as_ptr(),
            &mut win_raw,
        ) != 0
        {
            return false;
        }
        match CfGuard::from_owned(win_raw.cast()) {
            Some(g) => g,
            None => return false,
        }
    };

    if let Some(attr_fs) = cf_str("AXFullScreen") {
        // SAFETY: Queries optional `AXFullScreen` boolean attribute on `win_guard`.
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
    // SAFETY: Reads `AXPosition` and `AXSize` into stack structs and checks display coverage.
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
        PhysicalRect::new(
            pos.x.round() as i32,
            pos.y.round() as i32,
            size.width.round().max(0.0) as i32,
            size.height.round().max(0.0) as i32,
        )
    };

    let (_, space) = snapshot_display_space();
    space
        .all_frames_pts()
        .into_iter()
        .any(|frame| rect_covers_display(rect_pts, frame, 2))
}

pub(crate) fn is_fullscreen_app_active(cache: &Mutex<Option<(Instant, bool)>>) -> bool {
    let now = Instant::now();
    if let Ok(guard) = cache.lock()
        && let Some((ts, cached)) = *guard
        && now.duration_since(ts) < FULLSCREEN_CACHE_TTL
    {
        return cached;
    }
    let result = probe_fullscreen_uncached();
    if let Ok(mut guard) = cache.lock() {
        *guard = Some((now, result));
    }
    result
}
