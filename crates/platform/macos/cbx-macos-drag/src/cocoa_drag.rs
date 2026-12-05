//! macOS AppKit `NSDraggingSession` native cross-application drag-out implementation.
//!
//! Registers an immortal process-lifetime `ClipboardXDragSource` Objective-C class implementing
//! `NSDraggingSource`, synthesizes `NSLeftMouseDragged` events when async executors drain
//! `[NSApp currentEvent]`, and supports text (plus URL), file lists, and staged PNG images.

use std::ffi::{CStr, CString, c_char, c_void};
use std::path::PathBuf;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

use cbx_plat_drag::{NativeDragData, NativeDragOutcome};

use crate::staging::{
    ActiveNativeDragGuard, is_http_url, mark_native_drag_finished, stage_image_png_for_drag,
};

const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
const NS_EVENT_TYPE_LEFT_MOUSE_DOWN: usize = 1;
const NS_EVENT_TYPE_LEFT_MOUSE_DRAGGED: usize = 6;
const NS_DRAG_OPERATION_COPY: usize = 1;
const NS_DRAG_OPERATION_GENERIC: usize = 4;

static MACOS_DRAG_IS_FILES: AtomicBool = AtomicBool::new(false);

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
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> *mut c_void;
    fn sel_registerName(name: *const c_char) -> *mut c_void;
    fn objc_allocateClassPair(
        superclass: *mut c_void,
        name: *const c_char,
        extra_bytes: usize,
    ) -> *mut c_void;
    fn objc_registerClassPair(cls: *mut c_void);
    fn class_addMethod(
        cls: *mut c_void,
        name: *mut c_void,
        imp: *const c_void,
        types: *const c_char,
    ) -> bool;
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
            // SAFETY: Releases the pool pushed in `AutoreleasePool::new`.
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
    // SAFETY: Non-variadic `(id, SEL) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_ptr1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Non-variadic `(id, SEL, id) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1) }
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

unsafe fn msg_ptr3_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
    a3: *mut c_void,
) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Non-variadic `(id, SEL, id, id, id) -> id` Objective-C message send.
    let f: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
        *mut c_void,
    ) -> *mut c_void = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1, a2, a3) }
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

unsafe fn msg_isize0(obj: *mut c_void, s: *mut c_void) -> isize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> NSInteger` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_f64_0(obj: *mut c_void, s: *mut c_void) -> f64 {
    if obj.is_null() {
        return 0.0;
    }
    // SAFETY: Non-variadic `(id, SEL) -> NSTimeInterval` Objective-C message send.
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

unsafe fn msg_bool2_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Non-variadic `(id, SEL, id, id) -> BOOL` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> bool =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1, a2) }
}

unsafe fn msg_point0(obj: *mut c_void, s: *mut c_void) -> CgPoint {
    if obj.is_null() {
        return CgPoint::default();
    }
    // SAFETY: 16-byte `NSPoint`/`CGPoint` returns in registers on both x86_64 and aarch64 macOS.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> CgPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s) }
}

unsafe fn msg_convert_point(
    view: *mut c_void,
    s: *mut c_void,
    pt: CgPoint,
    from_view: *mut c_void,
) -> CgPoint {
    if view.is_null() {
        return pt;
    }
    // SAFETY: Non-variadic `convertPoint:fromView:` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CgPoint, *mut c_void) -> CgPoint =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `view` is a live `NSView*`.
    unsafe { f(view, s, pt, from_view) }
}

unsafe fn msg_set_dragging_frame(
    item: *mut c_void,
    s: *mut c_void,
    rect: CgRect,
    contents: *mut c_void,
) {
    if item.is_null() {
        return;
    }
    // SAFETY: Non-variadic `setDraggingFrame:contents:` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, CgRect, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `item` is a live `NSDraggingItem*`.
    unsafe { f(item, s, rect, contents) };
}

unsafe fn msg_make_mouse_event(
    nsevent_cls: *mut c_void,
    event_type: usize,
    location: CgPoint,
    timestamp: f64,
    window_number: isize,
) -> *mut c_void {
    if nsevent_cls.is_null() {
        return null_mut();
    }
    // SAFETY: Non-variadic factory signature for `NSEvent +mouseEventWithType:...`.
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
    // SAFETY: Invokes `NSEvent` class factory within an active autorelease pool.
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

unsafe fn nsstring_from_str(text: &str) -> *mut c_void {
    let Ok(cstr) = CString::new(text.replace('\0', "")) else {
        return null_mut();
    };
    // SAFETY: Creates an autoreleased `NSString` from valid UTF-8 C string.
    unsafe {
        msg_ptr1_ptr(
            cls(c"NSString"),
            sel(c"stringWithUTF8String:"),
            cstr.as_ptr().cast_mut().cast(),
        )
    }
}

unsafe extern "C" fn dragging_source_operation_mask(
    _this: *mut c_void,
    _cmd: *mut c_void,
    _session: *mut c_void,
    _context: isize,
) -> usize {
    if MACOS_DRAG_IS_FILES.load(Ordering::Acquire) {
        // Strictly advertise Copy for files/images so Finder never moves or deletes originals.
        NS_DRAG_OPERATION_COPY
    } else {
        NS_DRAG_OPERATION_COPY | NS_DRAG_OPERATION_GENERIC
    }
}

unsafe extern "C" fn dragging_session_ended(
    _this: *mut c_void,
    _cmd: *mut c_void,
    _session: *mut c_void,
    _screen_point: CgPoint,
    _operation: usize,
) {
    mark_native_drag_finished();
}

fn drag_source_singleton() -> *mut c_void {
    static SINGLETON_ADDR: OnceLock<usize> = OnceLock::new();
    let addr = *SINGLETON_ADDR.get_or_init(|| {
        // SAFETY: Dynamically registers an `NSObject` subclass implementing `NSDraggingSource`
        // and retains one immortal instance for process lifetime.
        unsafe {
            let mut src_cls = cls(c"ClipboardXNativeDragSource");
            if src_cls.is_null() {
                let nsobject = cls(c"NSObject");
                if nsobject.is_null() {
                    return 0;
                }
                let pair =
                    objc_allocateClassPair(nsobject, c"ClipboardXNativeDragSource".as_ptr(), 0);
                if pair.is_null() {
                    return 0;
                }
                let _ = class_addMethod(
                    pair,
                    sel(c"draggingSession:sourceOperationMaskForDraggingContext:"),
                    dragging_source_operation_mask as *const c_void,
                    c"Q@:@q".as_ptr(),
                );
                let _ = class_addMethod(
                    pair,
                    sel(c"draggingSession:endedAtPoint:operation:"),
                    dragging_session_ended as *const c_void,
                    c"v@:@{CGPoint=dd}Q".as_ptr(),
                );
                objc_registerClassPair(pair);
                src_cls = pair;
            }
            let inst = msg_ptr0(msg_ptr0(src_cls, sel(c"alloc")), sel(c"init"));
            inst as usize
        }
    });
    addr as *mut c_void
}

unsafe fn synthesize_left_drag_event(window: *mut c_void, win_pt: CgPoint) -> *mut c_void {
    // SAFETY: Builds an autoreleased `NSLeftMouseDragged` event anchored at `win_pt`.
    unsafe {
        let nsevent_cls = cls(c"NSEvent");
        if nsevent_cls.is_null() {
            return null_mut();
        }
        let win_num = msg_isize0(window, sel(c"windowNumber"));
        let proc_info = msg_ptr0(cls(c"NSProcessInfo"), sel(c"processInfo"));
        let timestamp = if proc_info.is_null() {
            0.0
        } else {
            msg_f64_0(proc_info, sel(c"systemUptime"))
        };
        msg_make_mouse_event(
            nsevent_cls,
            NS_EVENT_TYPE_LEFT_MOUSE_DRAGGED,
            win_pt,
            timestamp,
            win_num,
        )
    }
}

unsafe fn resolve_drag_window(app: *mut c_void) -> *mut c_void {
    // SAFETY: Picks `keyWindow`, falling back to `mainWindow` or first visible window.
    unsafe {
        let key = msg_ptr0(app, sel(c"keyWindow"));
        if !key.is_null() {
            return key;
        }
        let main = msg_ptr0(app, sel(c"mainWindow"));
        if !main.is_null() {
            return main;
        }
        let windows = msg_ptr0(app, sel(c"windows"));
        let count = msg_usize0(windows, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let is_vis = sel(c"isVisible");
        for i in 0..count {
            let win = msg_ptr1_usize(windows, obj_at, i);
            if !win.is_null() && msg_bool0(win, is_vis) {
                return win;
            }
        }
        null_mut()
    }
}

unsafe fn append_file_drag_items(items: *mut c_void, paths: &[PathBuf], drag_frame: CgRect) {
    // SAFETY: Builds `NSURL` + Finder icon `NSDraggingItem`s inside the active autorelease pool.
    unsafe {
        let drag_item_cls = cls(c"NSDraggingItem");
        let url_cls = cls(c"NSURL");
        let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
        let alloc_sel = sel(c"alloc");
        let autorelease_sel = sel(c"autorelease");
        let init_writer_sel = sel(c"initWithPasteboardWriter:");
        let set_frame_sel = sel(c"setDraggingFrame:contents:");
        let add_obj_sel = sel(c"addObject:");
        let file_url_sel = sel(c"fileURLWithPath:");
        let icon_for_file_sel = sel(c"iconForFile:");

        for path in paths {
            let raw = path.as_os_str().to_string_lossy();
            if raw.is_empty() {
                continue;
            }
            let ns_path = nsstring_from_str(&raw);
            let ns_url = msg_ptr1_ptr(url_cls, file_url_sel, ns_path);
            if ns_url.is_null() {
                continue;
            }
            let icon = msg_ptr1_ptr(ws, icon_for_file_sel, ns_path);
            let drag_item = msg_ptr0(
                msg_ptr1_ptr(msg_ptr0(drag_item_cls, alloc_sel), init_writer_sel, ns_url),
                autorelease_sel,
            );
            msg_set_dragging_frame(drag_item, set_frame_sel, drag_frame, icon);
            let _ = msg_ptr1_ptr(items, add_obj_sel, drag_item);
        }
    }
}

pub(crate) fn start_native_drag(data: &NativeDragData) -> NativeDragOutcome {
    match data {
        NativeDragData::Text(text) if text.is_empty() => return NativeDragOutcome::Cancelled,
        NativeDragData::Files(paths) if paths.iter().all(|p| p.as_os_str().is_empty()) => {
            return NativeDragOutcome::Cancelled;
        }
        NativeDragData::ImagePng { png_bytes, .. } if png_bytes.is_empty() => {
            return NativeDragOutcome::Cancelled;
        }
        _ => {}
    }

    // SAFETY: Read-only CoreGraphics query verifying the primary mouse button is still held.
    if !unsafe { CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 0) } {
        return NativeDragOutcome::Cancelled;
    }

    let _pool = AutoreleasePool::new();
    // SAFETY: Runs AppKit `NSDraggingSession` creation on the UI thread with validated selectors.
    unsafe {
        let app = msg_ptr0(cls(c"NSApplication"), sel(c"sharedApplication"));
        if app.is_null() {
            return NativeDragOutcome::Unsupported;
        }
        let window = resolve_drag_window(app);
        if window.is_null() {
            return NativeDragOutcome::Unsupported;
        }
        let content_view = msg_ptr0(window, sel(c"contentView"));
        if content_view.is_null() {
            return NativeDragOutcome::Unsupported;
        }

        let win_mouse_pt = msg_point0(window, sel(c"mouseLocationOutsideOfEventStream"));
        let mut event = msg_ptr0(app, sel(c"currentEvent"));
        let ev_type = if event.is_null() {
            0
        } else {
            msg_usize0(event, sel(c"type"))
        };
        if event.is_null()
            || (ev_type != NS_EVENT_TYPE_LEFT_MOUSE_DOWN
                && ev_type != NS_EVENT_TYPE_LEFT_MOUSE_DRAGGED)
        {
            event = synthesize_left_drag_event(window, win_mouse_pt);
        }
        if event.is_null() {
            return NativeDragOutcome::Cancelled;
        }

        let view_pt = msg_convert_point(
            content_view,
            sel(c"convertPoint:fromView:"),
            win_mouse_pt,
            null_mut(),
        );
        let drag_frame = CgRect {
            origin: CgPoint {
                x: (view_pt.x - 16.0).max(0.0),
                y: (view_pt.y - 16.0).max(0.0),
            },
            size: CgSize {
                width: 32.0,
                height: 32.0,
            },
        };

        let items = msg_ptr0(cls(c"NSMutableArray"), sel(c"array"));
        if items.is_null() {
            return NativeDragOutcome::Unsupported;
        }

        match data {
            NativeDragData::Text(text) => {
                MACOS_DRAG_IS_FILES.store(false, Ordering::Release);
                let pb_item_cls = cls(c"NSPasteboardItem");
                let drag_item_cls = cls(c"NSDraggingItem");
                let alloc_sel = sel(c"alloc");
                let init_sel = sel(c"init");
                let autorelease_sel = sel(c"autorelease");
                let set_str_sel = sel(c"setString:forType:");
                let pb_item = msg_ptr0(
                    msg_ptr0(msg_ptr0(pb_item_cls, alloc_sel), init_sel),
                    autorelease_sel,
                );
                let ns_text = nsstring_from_str(text);
                let uti_text = nsstring_from_str("public.utf8-plain-text");
                let _ = msg_bool2_ptr(pb_item, set_str_sel, ns_text, uti_text);
                let trimmed = text.trim();
                if is_http_url(trimmed) {
                    let ns_url_str = nsstring_from_str(trimmed);
                    let uti_url = nsstring_from_str("public.url");
                    let _ = msg_bool2_ptr(pb_item, set_str_sel, ns_url_str, uti_url);
                }
                let drag_item = msg_ptr0(
                    msg_ptr1_ptr(
                        msg_ptr0(drag_item_cls, alloc_sel),
                        sel(c"initWithPasteboardWriter:"),
                        pb_item,
                    ),
                    autorelease_sel,
                );
                msg_set_dragging_frame(
                    drag_item,
                    sel(c"setDraggingFrame:contents:"),
                    drag_frame,
                    null_mut(),
                );
                let _ = msg_ptr1_ptr(items, sel(c"addObject:"), drag_item);
            }
            NativeDragData::Files(paths) => {
                MACOS_DRAG_IS_FILES.store(true, Ordering::Release);
                append_file_drag_items(items, paths, drag_frame);
            }
            NativeDragData::ImagePng {
                png_bytes,
                suggested_file_name,
            } => {
                MACOS_DRAG_IS_FILES.store(true, Ordering::Release);
                let Some(staged_path) = stage_image_png_for_drag(png_bytes, suggested_file_name)
                else {
                    return NativeDragOutcome::Cancelled;
                };
                append_file_drag_items(items, &[staged_path], drag_frame);
            }
        }

        let item_count = msg_usize0(items, sel(c"count"));
        if item_count == 0 {
            return NativeDragOutcome::Cancelled;
        }
        let source = drag_source_singleton();
        if source.is_null() {
            return NativeDragOutcome::Unsupported;
        }

        let drag_guard = ActiveNativeDragGuard::enter();
        let session = msg_ptr3_ptr(
            content_view,
            sel(c"beginDraggingSessionWithItems:event:source:"),
            items,
            event,
            source,
        );
        if session.is_null() {
            tracing::debug!(item_count, "macOS AppKit drag session failed to start");
            drop(drag_guard);
            NativeDragOutcome::Cancelled
        } else {
            // Ownership transfers to `draggingSession:endedAtPoint:operation:` (with 30s timeout).
            std::mem::forget(drag_guard);
            tracing::debug!(item_count, "macOS AppKit drag session started");
            NativeDragOutcome::Accepted
        }
    }
}
