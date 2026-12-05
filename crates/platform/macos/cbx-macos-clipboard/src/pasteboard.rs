//! Native macOS `NSPasteboard` change-count acceleration, privacy marker inspection/attachment,
//! `clipboard-rs` multi-format read/write, and event-driven background watching.

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{CapturedClipboardEvent, ClipboardPayload, PlatformError};
use cbx_plat_clipboard::{ClipboardEventCallback, ClipboardWatchHandle, PrivacyProbeVerdict};
use clipboard_rs::common::RustImage;
use clipboard_rs::{
    Clipboard, ClipboardContent, ClipboardContext, ClipboardHandler, ClipboardWatcher,
    ClipboardWatcherContext, ContentFormat, RustImageData,
};

use crate::privacy::{
    MAX_CLIP_TEXT_BYTES, classify_pasteboard_types, dimensions_within_decode_budget,
    read_png_ihdr_dimensions, truncate_utf8_bytes,
};

#[cfg_attr(target_vendor = "apple", link(name = "AppKit", kind = "framework"))]
unsafe extern "C" {}

#[cfg_attr(target_vendor = "apple", link(name = "Foundation", kind = "framework"))]
unsafe extern "C" {}

#[link(name = "objc")]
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
            // SAFETY: Releases the pool created in `AutoreleasePool::new`.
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

unsafe fn msg_isize2_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
) -> isize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Non-variadic `(id, SEL, id, id) -> NSInteger` Objective-C message send.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees matching ObjC selector signature.
    unsafe { f(obj, s, a1, a2) }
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

unsafe fn nsstring_to_rust(ns_str: *mut c_void) -> Option<String> {
    if ns_str.is_null() {
        return None;
    }
    // SAFETY: `UTF8String` returns a NUL-terminated UTF-8 pointer valid within the autorelease pool.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *const c_char =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `ns_str` is a valid `NSString*`.
    let ptr = unsafe { f(ns_str, sel(c"UTF8String")) };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` is a valid NUL-terminated UTF-8 C string returned by `NSString::UTF8String`.
    let s = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .trim()
        .to_owned();
    if s.is_empty() { None } else { Some(s) }
}

fn read_general_pasteboard_types() -> Vec<String> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Enumerates `[NSPasteboard generalPasteboard].types` within an autorelease pool.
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

fn frontmost_source_app() -> (Option<String>, Option<String>) {
    let _pool = AutoreleasePool::new();
    // SAFETY: Queries `[NSWorkspace sharedWorkspace].frontmostApplication` metadata.
    unsafe {
        let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
        let app = msg_ptr0(ws, sel(c"frontmostApplication"));
        if app.is_null() {
            return (None, None);
        }
        let name = nsstring_to_rust(msg_ptr0(app, sel(c"localizedName")));
        let bundle_id = nsstring_to_rust(msg_ptr0(app, sel(c"bundleIdentifier")));
        (name, bundle_id)
    }
}

/// Attaches `org.nspasteboard.ConcealedType` and `org.nspasteboard.TransientType` to the current
/// general pasteboard contents without clearing the written secret payload.
fn attach_confidential_markers() {
    let _pool = AutoreleasePool::new();
    // SAFETY: Uses `addTypes:owner:` + `setData:forType:` on `[NSPasteboard generalPasteboard]`.
    unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return;
        }
        let types_arr = msg_ptr0(cls(c"NSMutableArray"), sel(c"array"));
        if types_arr.is_null() {
            return;
        }
        let concealed = nsstring_from_str("org.nspasteboard.ConcealedType");
        let transient = nsstring_from_str("org.nspasteboard.TransientType");
        let add_obj = sel(c"addObject:");
        let _ = msg_ptr1_ptr(types_arr, add_obj, concealed);
        let _ = msg_ptr1_ptr(types_arr, add_obj, transient);
        let _ = msg_isize2_ptr(pb, sel(c"addTypes:owner:"), types_arr, null_mut());

        let empty_data = msg_ptr0(cls(c"NSData"), sel(c"data"));
        let set_data = sel(c"setData:forType:");
        let _ = msg_bool2_ptr(pb, set_data, empty_data, concealed);
        let _ = msg_bool2_ptr(pb, set_data, empty_data, transient);
    }
}

pub(crate) fn sequence_number() -> Option<u64> {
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

pub(crate) fn probe_privacy() -> PrivacyProbeVerdict {
    let owned = read_general_pasteboard_types();
    let refs: Vec<&str> = owned.iter().map(String::as_str).collect();
    classify_pasteboard_types(&refs)
}

pub(crate) fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
    let verdict = probe_privacy();
    if verdict == PrivacyProbeVerdict::SkipConfidential {
        return Ok(None);
    }
    let ctx = ClipboardContext::new()
        .map_err(|e| PlatformError::Clipboard(format!("open NSPasteboard context failed: {e}")))?;

    if ctx.has(ContentFormat::Files)
        && let Ok(files) = ctx.get_files()
        && !files.is_empty()
    {
        return Ok(Some(ClipboardPayload::Files { paths: files }));
    }

    // Avoid eager image/PDF materialization when Microsoft Word deferred link types are present.
    if verdict != PrivacyProbeVerdict::SkipDeferredWordObject && ctx.has(ContentFormat::Image) {
        if let Ok(raw_png) = ctx.get_buffer("public.png")
            && let Some((w, h)) = read_png_ihdr_dimensions(&raw_png)
        {
            if !dimensions_within_decode_budget(w, h) {
                tracing::warn!(
                    width = w,
                    height = h,
                    "skipping oversized macOS PNG clipboard payload to protect memory"
                );
                return Ok(None);
            }
            return Ok(Some(ClipboardPayload::Image {
                png_bytes: raw_png,
                width: w,
                height: h,
            }));
        }
        if let Ok(img) = ctx.get_image() {
            let (w, h) = img.get_size();
            if dimensions_within_decode_budget(w, h)
                && let Ok(png) = img.to_png()
            {
                return Ok(Some(ClipboardPayload::Image {
                    png_bytes: png.get_bytes().to_vec(),
                    width: w,
                    height: h,
                }));
            }
        }
    }

    let html = ctx
        .has(ContentFormat::Html)
        .then(|| ctx.get_html().ok())
        .flatten()
        .filter(|h| h.len() <= MAX_CLIP_TEXT_BYTES);
    let rtf = ctx
        .has(ContentFormat::Rtf)
        .then(|| ctx.get_rich_text().ok())
        .flatten()
        .filter(|r| r.len() <= MAX_CLIP_TEXT_BYTES);
    if let Ok(raw_plain) = ctx.get_text() {
        let plain = truncate_utf8_bytes(&raw_plain, MAX_CLIP_TEXT_BYTES);
        if html.is_some() || rtf.is_some() {
            return Ok(Some(ClipboardPayload::RichText { plain, html, rtf }));
        }
        if !plain.is_empty() {
            return Ok(Some(ClipboardPayload::Text { plain }));
        }
    }

    Ok(None)
}

pub(crate) fn write_payload(
    payload: &ClipboardPayload,
    mark_confidential: bool,
    self_seq: &AtomicU64,
) -> Result<(), PlatformError> {
    let ctx = ClipboardContext::new()
        .map_err(|e| PlatformError::Clipboard(format!("open NSPasteboard context failed: {e}")))?;
    match payload {
        ClipboardPayload::Text { plain } => ctx
            .set_text(plain.clone())
            .map_err(|e| PlatformError::Clipboard(e.to_string()))?,
        ClipboardPayload::RichText { plain, html, rtf } => {
            let mut contents = Vec::with_capacity(3);
            if !plain.is_empty() {
                contents.push(ClipboardContent::Text(plain.clone()));
            }
            if let Some(h) = html {
                contents.push(ClipboardContent::Html(h.clone()));
            }
            if let Some(r) = rtf {
                contents.push(ClipboardContent::Rtf(r.clone()));
            }
            if contents.is_empty() {
                ctx.set_text(plain.clone())
                    .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
            } else {
                ctx.set(contents)
                    .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
            }
        }
        ClipboardPayload::Image { png_bytes, .. } => {
            let img = RustImageData::from_bytes(png_bytes)
                .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
            ctx.set_image(img)
                .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        }
        ClipboardPayload::Files { paths } => ctx
            .set_files(paths.clone())
            .map_err(|e| PlatformError::Clipboard(e.to_string()))?,
    }
    if mark_confidential {
        attach_confidential_markers();
    }
    if let Some(seq) = sequence_number() {
        self_seq.store(seq, Ordering::Release);
    }
    Ok(())
}

pub(crate) fn clear(self_seq: &AtomicU64) -> Result<(), PlatformError> {
    let ctx = ClipboardContext::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
    ctx.clear()
        .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
    if let Some(seq) = sequence_number() {
        self_seq.store(seq, Ordering::Release);
    }
    Ok(())
}

struct MacosWatchHandler {
    callback: ClipboardEventCallback,
    self_seq: Arc<AtomicU64>,
}

impl ClipboardHandler for MacosWatchHandler {
    fn on_clipboard_change(&mut self) {
        if let Some(seq) = sequence_number()
            && seq == self.self_seq.load(Ordering::Acquire)
        {
            return;
        }
        if probe_privacy() == PrivacyProbeVerdict::SkipConfidential {
            return;
        }
        if let Ok(Some(payload)) = read_snapshot() {
            let (source_app_name, source_app_id) = frontmost_source_app();
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            (self.callback)(CapturedClipboardEvent {
                payload,
                source_app_name,
                source_app_id,
                captured_at_ms: now_ms,
            });
        }
    }
}

pub(crate) fn start_watcher(
    callback: ClipboardEventCallback,
    self_seq: Arc<AtomicU64>,
) -> Result<ClipboardWatchHandle, PlatformError> {
    let mut watcher = ClipboardWatcherContext::new().map_err(|e| {
        PlatformError::Clipboard(format!("init macOS clipboard watcher failed: {e}"))
    })?;
    let shutdown = watcher.get_shutdown_channel();
    watcher.add_handler(MacosWatchHandler { callback, self_seq });
    let _ = std::thread::Builder::new()
        .name("cbx-macos-clipboard-watch".to_owned())
        .spawn(move || {
            watcher.start_watch();
        });
    Ok(ClipboardWatchHandle::new(move || {
        shutdown.stop();
    }))
}
