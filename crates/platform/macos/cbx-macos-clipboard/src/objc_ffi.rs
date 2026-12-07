//! Minimal AppKit `NSPasteboard`, `NSBitmapImageRep`, and Foundation `NSString`/`NSData`/`NSURL`
//! Objective-C runtime bindings for `cbx-macos-clipboard` (zero third-party clipboard crate).

use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;

use cbx_model::{ClipboardPayload, PlatformError};
use cbx_plat_clipboard::{normalize_html_for_clipboard_write, read_png_ihdr_dimensions};

const NS_BITMAP_IMAGE_FILE_TYPE_PNG: usize = 4;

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

pub(crate) struct MacosRawPasteboard {
    pub formats: Vec<String>,
    pub files: Vec<String>,
    pub plain_text: Option<String>,
    pub html: Option<String>,
    pub rtf: Option<String>,
    pub native_png: Option<Vec<u8>>,
    pub raw_tiff: Option<Vec<u8>>,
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
    // SAFETY: Exact non-variadic `(id, SEL) -> id` Objective-C message send signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id, SEL) -> id`.
    unsafe { f(obj, s) }
}

unsafe fn msg_ptr1_ptr(obj: *mut c_void, s: *mut c_void, a1: *const c_void) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic `(id, SEL, const void*) -> id` signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one pointer argument and return `id`.
    unsafe { f(obj, s, a1) }
}

unsafe fn msg_ptr1_usize(obj: *mut c_void, s: *mut c_void, a1: usize) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic Objective-C message send taking one `NSUInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` accept one `NSUInteger` and return `id`.
    unsafe { f(obj, s, a1) }
}

unsafe fn msg_ptr2_bytes_len(
    obj: *mut c_void,
    s: *mut c_void,
    bytes: *const c_void,
    len: usize,
) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic `(id, SEL, const void*, NSUInteger) -> id` signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void, usize) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `bytes` is valid for `len` bytes during the call.
    unsafe { f(obj, s, bytes, len) }
}

unsafe fn msg_ptr2_usize_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: usize,
    a2: *mut c_void,
) -> *mut c_void {
    if obj.is_null() {
        return null_mut();
    }
    // SAFETY: Exact non-variadic `(id, SEL, NSUInteger, id) -> id` signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_void) -> *mut c_void =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees arguments match `representationUsingType:properties:`.
    unsafe { f(obj, s, a1, a2) }
}

unsafe fn msg_void1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) {
    if obj.is_null() {
        return;
    }
    // SAFETY: Exact non-variadic `(id, SEL, id) -> void` signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id, SEL, id) -> void`.
    unsafe { f(obj, s, a1) };
}

unsafe fn msg_bool1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: On both arm64 (`bool`) and x86_64 (`signed char`), `u8 != 0` safely reads ObjC `BOOL`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> u8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` match `(id, SEL, id) -> BOOL`.
    unsafe { f(obj, s, a1) != 0 }
}

unsafe fn msg_bool2_ptr_ptr(
    obj: *mut c_void,
    s: *mut c_void,
    a1: *mut c_void,
    a2: *mut c_void,
) -> bool {
    if obj.is_null() {
        return false;
    }
    // SAFETY: Exact non-variadic `(id, SEL, id, id) -> BOOL` signature.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u8 =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj`, `s`, `a1`, `a2` match `setString:forType:` / `setData:forType:`.
    unsafe { f(obj, s, a1, a2) != 0 }
}

unsafe fn msg_usize0(obj: *mut c_void, s: *mut c_void) -> usize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic Objective-C message send returning `NSUInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSUInteger`.
    unsafe { f(obj, s) }
}

unsafe fn msg_isize0(obj: *mut c_void, s: *mut c_void) -> isize {
    if obj.is_null() {
        return 0;
    }
    // SAFETY: Exact non-variadic Objective-C message send returning `NSInteger`.
    let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
    // SAFETY: Caller guarantees `obj` and `s` return `NSInteger`.
    unsafe { f(obj, s) }
}

unsafe fn rust_to_nsstring(text: &str) -> Option<*mut c_void> {
    let cleaned: String = if text.contains('\0') {
        text.chars().filter(|&c| c != '\0').collect()
    } else {
        text.to_owned()
    };
    let cstr = CString::new(cleaned).ok()?;
    // SAFETY: Creates an autoreleased `NSString*` from a valid NUL-terminated UTF-8 CString.
    let obj = unsafe {
        msg_ptr1_ptr(
            cls(c"NSString"),
            sel(c"stringWithUTF8String:"),
            cstr.as_ptr().cast::<c_void>(),
        )
    };
    (!obj.is_null()).then_some(obj)
}

unsafe fn nsstring_to_rust_lossless(ns_str: *mut c_void) -> Option<String> {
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
    Some(
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned(),
    )
}

unsafe fn nsdata_to_vec(ns_data: *mut c_void, max_bytes: usize) -> Option<Vec<u8>> {
    if ns_data.is_null() {
        return None;
    }
    // SAFETY: Queries `[data length]` and `[data bytes]` on a valid `NSData*` instance.
    unsafe {
        let len = msg_usize0(ns_data, sel(c"length"));
        if len == 0 || len > max_bytes {
            return None;
        }
        let ptr = msg_ptr0(ns_data, sel(c"bytes"));
        if ptr.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(ptr.cast::<u8>(), len).to_vec())
    }
}

unsafe fn slice_to_nsdata(bytes: &[u8]) -> Option<*mut c_void> {
    // SAFETY: Creates an autoreleased `NSData*` by copying `bytes`.
    let obj = unsafe {
        msg_ptr2_bytes_len(
            cls(c"NSData"),
            sel(c"dataWithBytes:length:"),
            bytes.as_ptr().cast::<c_void>(),
            bytes.len(),
        )
    };
    (!obj.is_null()).then_some(obj)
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
    // SAFETY: Reads `[NSPasteboard generalPasteboard].types` inside an active autorelease pool.
    unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return Vec::new();
        }
        read_types_from_pasteboard_ptr(pb)
    }
}

unsafe fn read_types_from_pasteboard_ptr(pb: *mut c_void) -> Vec<String> {
    // SAFETY: Caller guarantees `pb` is a live `NSPasteboard*` within an autorelease pool.
    unsafe {
        let types = msg_ptr0(pb, sel(c"types"));
        let count = msg_usize0(types, sel(c"count"));
        let obj_at = sel(c"objectAtIndex:");
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            let item = msg_ptr1_usize(types, obj_at, i);
            if let Some(name) = nsstring_to_rust_lossless(item) {
                let trimmed = name.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_owned());
                }
            }
        }
        out
    }
}

pub(crate) fn read_pasteboard_raw(
    max_text_bytes: usize,
    max_image_bytes: usize,
) -> Option<MacosRawPasteboard> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Reads `NSPasteboard.generalPasteboard` types, items, strings, and data buffers
    // within a single autorelease pool scope on this thread.
    unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return None;
        }
        let formats = read_types_from_pasteboard_ptr(pb);

        let mut files = Vec::new();
        if let Some(file_uti) = rust_to_nsstring("public.file-url") {
            let items = msg_ptr0(pb, sel(c"pasteboardItems"));
            let item_count = msg_usize0(items, sel(c"count")).min(4_096);
            let obj_at = sel(c"objectAtIndex:");
            let str_for_type = sel(c"stringForType:");
            let url_cls = cls(c"NSURL");
            let url_with_str = sel(c"URLWithString:");
            let file_path_url_sel = sel(c"filePathURL");
            let path_sel = sel(c"path");

            for i in 0..item_count {
                let pb_item = msg_ptr1_usize(items, obj_at, i);
                let url_ns_str = msg_ptr1_ptr(pb_item, str_for_type, file_uti.cast_const());
                if url_ns_str.is_null() {
                    continue;
                }
                let ns_url = msg_ptr1_ptr(url_cls, url_with_str, url_ns_str.cast_const());
                if ns_url.is_null() {
                    continue;
                }
                let resolved_url = {
                    let fp = msg_ptr0(ns_url, file_path_url_sel);
                    if fp.is_null() { ns_url } else { fp }
                };
                let path_ns = msg_ptr0(resolved_url, path_sel);
                if let Some(p) = nsstring_to_rust_lossless(path_ns)
                    && !p.trim().is_empty()
                {
                    files.push(p);
                }
            }
        }

        let str_for_type = sel(c"stringForType:");
        let data_for_type = sel(c"dataForType:");

        let plain_text = rust_to_nsstring("public.utf8-plain-text").and_then(|uti| {
            nsstring_to_rust_lossless(msg_ptr1_ptr(pb, str_for_type, uti.cast_const()))
        });

        let html = rust_to_nsstring("public.html")
            .and_then(|uti| {
                nsstring_to_rust_lossless(msg_ptr1_ptr(pb, str_for_type, uti.cast_const()))
            })
            .filter(|s| s.len() <= max_text_bytes && !s.is_empty());

        let rtf = rust_to_nsstring("public.rtf")
            .and_then(|uti| {
                nsdata_to_vec(
                    msg_ptr1_ptr(pb, data_for_type, uti.cast_const()),
                    max_text_bytes,
                )
            })
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
            .filter(|s| !s.is_empty());

        let native_png = rust_to_nsstring("public.png").and_then(|uti| {
            nsdata_to_vec(
                msg_ptr1_ptr(pb, data_for_type, uti.cast_const()),
                max_image_bytes,
            )
        });

        let raw_tiff = if native_png.is_none() {
            rust_to_nsstring("public.tiff").and_then(|uti| {
                nsdata_to_vec(
                    msg_ptr1_ptr(pb, data_for_type, uti.cast_const()),
                    max_image_bytes,
                )
            })
        } else {
            None
        };

        Some(MacosRawPasteboard {
            formats,
            files,
            plain_text,
            html,
            rtf,
            native_png,
            raw_tiff,
        })
    }
}

pub(crate) fn convert_tiff_to_png_with_dims(
    tiff_bytes: &[u8],
    max_image_bytes: usize,
) -> Option<(Vec<u8>, u32, u32)> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Converts `NSData` TIFF bytes via AppKit `NSBitmapImageRep` into PNG bytes.
    let png_bytes = unsafe {
        let tiff_data = slice_to_nsdata(tiff_bytes)?;
        let rep = msg_ptr1_ptr(
            cls(c"NSBitmapImageRep"),
            sel(c"imageRepWithData:"),
            tiff_data.cast_const(),
        );
        if rep.is_null() {
            return None;
        }
        let empty_dict = msg_ptr0(cls(c"NSDictionary"), sel(c"dictionary"));
        let png_data = msg_ptr2_usize_ptr(
            rep,
            sel(c"representationUsingType:properties:"),
            NS_BITMAP_IMAGE_FILE_TYPE_PNG,
            empty_dict,
        );
        nsdata_to_vec(png_data, max_image_bytes)?
    };
    let (w, h) = read_png_ihdr_dimensions(&png_bytes)?;
    Some((png_bytes, w, h))
}

pub(crate) fn clear_general_pasteboard() -> Result<(), PlatformError> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Invokes `[[NSPasteboard generalPasteboard] clearContents]`.
    unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return Err(PlatformError::Clipboard(
                "NSPasteboard.generalPasteboard unavailable".to_owned(),
            ));
        }
        let _ = msg_isize0(pb, sel(c"clearContents"));
    }
    Ok(())
}

pub(crate) fn write_pasteboard_payload(payload: &ClipboardPayload) -> Result<(), PlatformError> {
    let _pool = AutoreleasePool::new();
    // SAFETY: Clears `NSPasteboard.generalPasteboard` and populates matching UTI representations.
    unsafe {
        let pb = msg_ptr0(cls(c"NSPasteboard"), sel(c"generalPasteboard"));
        if pb.is_null() {
            return Err(PlatformError::Clipboard(
                "NSPasteboard.generalPasteboard unavailable".to_owned(),
            ));
        }
        let _ = msg_isize0(pb, sel(c"clearContents"));

        let set_str = sel(c"setString:forType:");
        let set_data = sel(c"setData:forType:");

        match payload {
            ClipboardPayload::Text { plain } => {
                let ns_str = rust_to_nsstring(plain).ok_or_else(|| {
                    PlatformError::Clipboard("encode UTF-8 text failed".to_owned())
                })?;
                let uti = rust_to_nsstring("public.utf8-plain-text")
                    .ok_or_else(|| PlatformError::Clipboard("encode UTI failed".to_owned()))?;
                if !msg_bool2_ptr_ptr(pb, set_str, ns_str, uti) {
                    return Err(PlatformError::Clipboard(
                        "NSPasteboard setString:forType: failed".to_owned(),
                    ));
                }
            }
            ClipboardPayload::RichText { plain, html, rtf } => {
                if let (Some(ns_str), Some(uti)) = (
                    rust_to_nsstring(plain),
                    rust_to_nsstring("public.utf8-plain-text"),
                ) {
                    let _ = msg_bool2_ptr_ptr(pb, set_str, ns_str, uti);
                }
                if let Some(h) = html {
                    let clean_html = normalize_html_for_clipboard_write(h);
                    if !clean_html.is_empty()
                        && let (Some(ns_html), Some(uti)) = (
                            rust_to_nsstring(&clean_html),
                            rust_to_nsstring("public.html"),
                        )
                    {
                        let _ = msg_bool2_ptr_ptr(pb, set_str, ns_html, uti);
                    }
                }
                if let Some(r) = rtf
                    && !r.is_empty()
                    && let (Some(ns_rtf), Some(uti)) = (
                        slice_to_nsdata(r.as_bytes()),
                        rust_to_nsstring("public.rtf"),
                    )
                {
                    let _ = msg_bool2_ptr_ptr(pb, set_data, ns_rtf, uti);
                }
            }
            ClipboardPayload::Image { png_bytes, .. } => {
                let ns_png = slice_to_nsdata(png_bytes)
                    .ok_or_else(|| PlatformError::Clipboard("encode NSData failed".to_owned()))?;
                let uti = rust_to_nsstring("public.png")
                    .ok_or_else(|| PlatformError::Clipboard("encode PNG UTI failed".to_owned()))?;
                if !msg_bool2_ptr_ptr(pb, set_data, ns_png, uti) {
                    return Err(PlatformError::Clipboard(
                        "NSPasteboard setData:forType: public.png failed".to_owned(),
                    ));
                }
            }
            ClipboardPayload::Files { paths } => {
                let arr = msg_ptr0(cls(c"NSMutableArray"), sel(c"array"));
                let add_obj = sel(c"addObject:");
                let url_cls = cls(c"NSURL");
                let file_url_sel = sel(c"fileURLWithPath:");
                for p in paths {
                    let trimmed = p.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Some(ns_path) = rust_to_nsstring(trimmed) {
                        let ns_url = msg_ptr1_ptr(url_cls, file_url_sel, ns_path.cast_const());
                        if !ns_url.is_null() {
                            msg_void1_ptr(arr, add_obj, ns_url);
                        }
                    }
                }
                if msg_usize0(arr, sel(c"count")) == 0
                    || !msg_bool1_ptr(pb, sel(c"writeObjects:"), arr)
                {
                    return Err(PlatformError::Clipboard(
                        "NSPasteboard writeObjects: file URLs failed".to_owned(),
                    ));
                }
            }
        }
    }
    Ok(())
}
