//! Linux X11 XDND v5 native drag-out implementation (`dlopen("libX11.so.6")`).
//!
//! Supports `XdndProxy` bidirectional validation, `XdndAware` v3..=v5 negotiation, initial
//! target seeding, real event timestamp propagation on `XdndDrop`, `SelectionRequest` serving
//! (`TARGETS`, `text/uri-list`, UTF-8/plain text, and `image/png` + temp PNG file export),
//! `Esc` keymap cancellation, and right-click cancellation.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cbx_plat_drag::{NativeDragData, NativeDragOutcome};

/// Maximum time to keep serving `SelectionRequest` after sending `XdndDrop` while waiting for
/// the target's `XdndFinished` confirmation.
pub const XDND_DROP_FINISH_TIMEOUT: Duration = Duration::from_millis(2_500);

/// Packs signed root pointer coordinates `(x, y)` into XDND `XdndPosition` `data.l[2]`
/// `(x << 16) | y`, clamping each axis to `0..=0xFFFF`.
pub fn pack_xdnd_position_xy(x: i32, y: i32) -> u32 {
    let cx = x.clamp(0, 0xFFFF) as u32;
    let cy = y.clamp(0, 0xFFFF) as u32;
    (cx << 16) | cy
}

/// Returns `true` when `text` (trimmed) is a single-line `http://` or `https://` URL.
pub fn is_http_url(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        !rest.is_empty() && !rest.starts_with('/')
    } else {
        false
    }
}

/// Writes an in-memory PNG drag payload into a sanitized unique temp file so file-based drop
/// targets also accept dragged images via `text/uri-list`.
pub fn stage_temp_drag_png(png_bytes: &[u8], suggested_name: &str) -> io::Result<PathBuf> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
    let dir = std::env::temp_dir().join("clipboardx-drag");
    std::fs::create_dir_all(&dir)?;

    let stem_raw = suggested_name
        .strip_suffix(".png")
        .unwrap_or(suggested_name);
    let stem: String = stem_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(48)
        .collect();
    let clean_stem = if stem.is_empty() {
        "clipboardx-image"
    } else {
        stem.as_str()
    };
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!(
        "{clean_stem}-{}-{ts_ms}-{seq}.png",
        std::process::id()
    ));
    std::fs::write(&path, png_bytes)?;
    Ok(path)
}

#[cfg(target_os = "linux")]
mod imp {
    use std::ffi::{CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
    use std::ptr::{null, null_mut};
    use std::sync::{Once, OnceLock};
    use std::time::{Duration, Instant};

    use cbx_plat_drag::{NativeDragData, NativeDragOutcome, encode_uri_list};

    use crate::keymap::{XK_ESCAPE, x11_keymap_has_keycode};

    use super::{
        XDND_DROP_FINISH_TIMEOUT, is_http_url, pack_xdnd_position_xy, stage_temp_drag_png,
    };

    const RTLD_LAZY: c_int = 1;
    const RTLD_LOCAL: c_int = 0;
    const CURRENT_TIME: c_ulong = 0;
    const NONE: c_ulong = 0;
    const ANY_PROPERTY_TYPE: c_ulong = 0;
    const PROP_MODE_REPLACE: c_int = 0;
    const GRAB_MODE_ASYNC: c_int = 1;
    const XA_ATOM: c_ulong = 4;
    const XA_WINDOW: c_ulong = 33;

    const BUTTON_PRESS: c_int = 4;
    const BUTTON_RELEASE: c_int = 5;
    const MOTION_NOTIFY: c_int = 6;
    const SELECTION_REQUEST: c_int = 30;
    const SELECTION_NOTIFY: c_int = 31;
    const CLIENT_MESSAGE: c_int = 33;

    const BUTTON_PRESS_MASK: c_long = 1 << 2;
    const BUTTON_RELEASE_MASK: c_long = 1 << 3;
    const POINTER_MOTION_MASK: c_long = 1 << 6;
    const BUTTON1_MASK: c_uint = 1 << 8;

    type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

    unsafe extern "C" fn x11_ignore_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
        0
    }

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    trait ULongExt: Copy {
        fn to_u64(self) -> u64;
        fn from_u64(v: u64) -> Self;
    }

    impl ULongExt for u64 {
        fn to_u64(self) -> u64 {
            self
        }
        fn from_u64(v: u64) -> Self {
            v
        }
    }

    impl ULongExt for u32 {
        fn to_u64(self) -> u64 {
            u64::from(self)
        }
        fn from_u64(v: u64) -> Self {
            v as u32
        }
    }

    trait LongExt: Copy {
        fn to_i64(self) -> i64;
        fn from_i64(v: i64) -> Self;
        fn from_u32(v: u32) -> Self;
    }

    impl LongExt for i64 {
        fn to_i64(self) -> i64 {
            self
        }
        fn from_i64(v: i64) -> Self {
            v
        }
        fn from_u32(v: u32) -> Self {
            i64::from(v)
        }
    }

    impl LongExt for i32 {
        fn to_i64(self) -> i64 {
            i64::from(self)
        }
        fn from_i64(v: i64) -> Self {
            v as i32
        }
        fn from_u32(v: u32) -> Self {
            v as i32
        }
    }

    fn ulong_to_clong(v: c_ulong) -> c_long {
        LongExt::from_i64(ULongExt::to_u64(v) as i64)
    }

    fn clong_to_ulong(v: c_long) -> c_ulong {
        ULongExt::from_u64(LongExt::to_i64(v) as u64)
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XClientMessageData {
        l: [c_long; 5],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XClientMessageEvent {
        event_type: c_int,
        _serial: c_ulong,
        _send_event: c_int,
        _display: *mut c_void,
        _window: c_ulong,
        message_type: c_ulong,
        _format: c_int,
        data: XClientMessageData,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XButtonEvent {
        _event_type: c_int,
        _serial: c_ulong,
        _send_event: c_int,
        _display: *mut c_void,
        _window: c_ulong,
        _root: c_ulong,
        _subwindow: c_ulong,
        time: c_ulong,
        _x: c_int,
        _y: c_int,
        _x_root: c_int,
        _y_root: c_int,
        _state: c_uint,
        button: c_uint,
        _same_screen: c_int,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XMotionEvent {
        _event_type: c_int,
        _serial: c_ulong,
        _send_event: c_int,
        _display: *mut c_void,
        _window: c_ulong,
        _root: c_ulong,
        _subwindow: c_ulong,
        time: c_ulong,
        _x: c_int,
        _y: c_int,
        x_root: c_int,
        y_root: c_int,
        _state: c_uint,
        _is_hint: c_char,
        _same_screen: c_int,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XSelectionRequestEvent {
        _event_type: c_int,
        _serial: c_ulong,
        _send_event: c_int,
        _display: *mut c_void,
        _owner: c_ulong,
        requestor: c_ulong,
        selection: c_ulong,
        target: c_ulong,
        property: c_ulong,
        time: c_ulong,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XSelectionEvent {
        event_type: c_int,
        _serial: c_ulong,
        _send_event: c_int,
        _display: *mut c_void,
        _requestor: c_ulong,
        _selection: c_ulong,
        _target: c_ulong,
        property: c_ulong,
        _time: c_ulong,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    union XEvent {
        event_type: c_int,
        button: XButtonEvent,
        motion: XMotionEvent,
        client: XClientMessageEvent,
        sel_req: XSelectionRequestEvent,
        sel_notify: XSelectionEvent,
        _pad: [c_long; 24],
    }

    struct XdndApi {
        open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
        close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
        set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
        default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
        intern_atom: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong,
        set_selection_owner: unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_ulong) -> c_int,
        get_window_property: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_ulong,
            c_long,
            c_long,
            c_int,
            c_ulong,
            *mut c_ulong,
            *mut c_int,
            *mut c_ulong,
            *mut c_ulong,
            *mut *mut c_uchar,
        ) -> c_int,
        change_property: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_ulong,
            c_ulong,
            c_int,
            c_int,
            *const c_uchar,
            c_int,
        ) -> c_int,
        query_pointer: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            *mut c_ulong,
            *mut c_ulong,
            *mut c_int,
            *mut c_int,
            *mut c_int,
            *mut c_int,
            *mut c_uint,
        ) -> c_int,
        query_keymap: unsafe extern "C" fn(*mut c_void, *mut c_char) -> c_int,
        keysym_to_keycode: unsafe extern "C" fn(*mut c_void, c_ulong) -> u8,
        translate_coordinates: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_ulong,
            c_int,
            c_int,
            *mut c_int,
            *mut c_int,
            *mut c_ulong,
        ) -> c_int,
        send_event: unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_long, *mut XEvent) -> c_int,
        create_simple_window: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_int,
            c_int,
            c_uint,
            c_uint,
            c_uint,
            c_ulong,
            c_ulong,
        ) -> c_ulong,
        destroy_window: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
        grab_pointer: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_int,
            c_uint,
            c_int,
            c_int,
            c_ulong,
            c_ulong,
            c_ulong,
        ) -> c_int,
        ungrab_pointer: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
        pending: unsafe extern "C" fn(*mut c_void) -> c_int,
        next_event: unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int,
        flush: unsafe extern "C" fn(*mut c_void) -> c_int,
        free: unsafe extern "C" fn(*mut c_void) -> c_int,
    }

    // SAFETY: Resolved dynamic library symbols stay valid and immutable for process lifetime.
    unsafe impl Send for XdndApi {}
    // SAFETY: XDND opens a private Display per drag session.
    unsafe impl Sync for XdndApi {}

    static XDND_API: OnceLock<Option<XdndApi>> = OnceLock::new();

    fn load_api() -> Option<&'static XdndApi> {
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
            return None;
        }
        XDND_API
            .get_or_init(|| {
                // SAFETY: Dynamically loads minimal XDND symbols from `libX11.so.6`.
                unsafe {
                    let lib = dlopen(c"libX11.so.6".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
                    if lib.is_null() {
                        return None;
                    }
                    macro_rules! sym {
                        ($name:expr, $ty:ty) => {{
                            let p = dlsym(lib, $name.as_ptr());
                            if p.is_null() {
                                return None;
                            }
                            std::mem::transmute::<*mut c_void, $ty>(p)
                        }};
                    }
                    let api = XdndApi {
                        open_display: sym!(
                            c"XOpenDisplay",
                            unsafe extern "C" fn(*const c_char) -> *mut c_void
                        ),
                        close_display: sym!(
                            c"XCloseDisplay",
                            unsafe extern "C" fn(*mut c_void) -> c_int
                        ),
                        set_error_handler: sym!(
                            c"XSetErrorHandler",
                            unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>
                        ),
                        default_root_window: sym!(
                            c"XDefaultRootWindow",
                            unsafe extern "C" fn(*mut c_void) -> c_ulong
                        ),
                        intern_atom: sym!(
                            c"XInternAtom",
                            unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong
                        ),
                        set_selection_owner: sym!(
                            c"XSetSelectionOwner",
                            unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_ulong) -> c_int
                        ),
                        get_window_property: sym!(
                            c"XGetWindowProperty",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                c_ulong,
                                c_long,
                                c_long,
                                c_int,
                                c_ulong,
                                *mut c_ulong,
                                *mut c_int,
                                *mut c_ulong,
                                *mut c_ulong,
                                *mut *mut c_uchar,
                            ) -> c_int
                        ),
                        change_property: sym!(
                            c"XChangeProperty",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                c_ulong,
                                c_ulong,
                                c_int,
                                c_int,
                                *const c_uchar,
                                c_int,
                            ) -> c_int
                        ),
                        query_pointer: sym!(
                            c"XQueryPointer",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                *mut c_ulong,
                                *mut c_ulong,
                                *mut c_int,
                                *mut c_int,
                                *mut c_int,
                                *mut c_int,
                                *mut c_uint,
                            ) -> c_int
                        ),
                        query_keymap: sym!(
                            c"XQueryKeymap",
                            unsafe extern "C" fn(*mut c_void, *mut c_char) -> c_int
                        ),
                        keysym_to_keycode: sym!(
                            c"XKeysymToKeycode",
                            unsafe extern "C" fn(*mut c_void, c_ulong) -> u8
                        ),
                        translate_coordinates: sym!(
                            c"XTranslateCoordinates",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                c_ulong,
                                c_int,
                                c_int,
                                *mut c_int,
                                *mut c_int,
                                *mut c_ulong,
                            ) -> c_int
                        ),
                        send_event: sym!(
                            c"XSendEvent",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                c_int,
                                c_long,
                                *mut XEvent,
                            ) -> c_int
                        ),
                        create_simple_window: sym!(
                            c"XCreateSimpleWindow",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                c_int,
                                c_int,
                                c_uint,
                                c_uint,
                                c_uint,
                                c_ulong,
                                c_ulong,
                            ) -> c_ulong
                        ),
                        destroy_window: sym!(
                            c"XDestroyWindow",
                            unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int
                        ),
                        grab_pointer: sym!(
                            c"XGrabPointer",
                            unsafe extern "C" fn(
                                *mut c_void,
                                c_ulong,
                                c_int,
                                c_uint,
                                c_int,
                                c_int,
                                c_ulong,
                                c_ulong,
                                c_ulong,
                            ) -> c_int
                        ),
                        ungrab_pointer: sym!(
                            c"XUngrabPointer",
                            unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int
                        ),
                        pending: sym!(c"XPending", unsafe extern "C" fn(*mut c_void) -> c_int),
                        next_event: sym!(
                            c"XNextEvent",
                            unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int
                        ),
                        flush: sym!(c"XFlush", unsafe extern "C" fn(*mut c_void) -> c_int),
                        free: sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int),
                    };
                    static INSTALL_ERR: Once = Once::new();
                    INSTALL_ERR.call_once(|| {
                        let _ = (api.set_error_handler)(Some(x11_ignore_error));
                    });
                    Some(api)
                }
            })
            .as_ref()
    }

    struct XdndSessionCleanup<'a> {
        api: &'a XdndApi,
        dpy: *mut c_void,
        src_win: c_ulong,
        pointer_grabbed: bool,
    }

    impl Drop for XdndSessionCleanup<'_> {
        fn drop(&mut self) {
            // SAFETY: Releases only resources owned by this private XDND session Display.
            unsafe {
                if self.pointer_grabbed {
                    let _ = (self.api.ungrab_pointer)(self.dpy, CURRENT_TIME);
                }
                if self.src_win != NONE {
                    let _ = (self.api.destroy_window)(self.dpy, self.src_win);
                }
                if !self.dpy.is_null() {
                    let _ = (self.api.close_display)(self.dpy);
                }
            }
        }
    }

    unsafe fn intern_atom(api: &XdndApi, dpy: *mut c_void, name: &str) -> c_ulong {
        let Ok(cstr) = CString::new(name) else {
            return NONE;
        };
        // SAFETY: `dpy` is open and `cstr` is NUL-terminated.
        unsafe { (api.intern_atom)(dpy, cstr.as_ptr(), 0) }
    }

    unsafe fn read_single_long_prop(
        api: &XdndApi,
        dpy: *mut c_void,
        win: c_ulong,
        prop: c_ulong,
        req_type: c_ulong,
    ) -> Option<c_long> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Queries 1 format-32 property element and immediately frees Xlib buffer.
        let status = unsafe {
            (api.get_window_property)(
                dpy,
                win,
                prop,
                0,
                1,
                0,
                req_type,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut data,
            )
        };
        if status != 0 || data.is_null() {
            return None;
        }
        let val = if nitems >= 1 && actual_format == 32 {
            // SAFETY: Reads 1 `c_long` via `read_unaligned`.
            Some(unsafe { std::ptr::read_unaligned(data.cast::<c_long>()) })
        } else {
            None
        };
        // SAFETY: Frees Xlib buffer.
        unsafe {
            let _ = (api.free)(data.cast());
        }
        val
    }

    unsafe fn xdnd_aware_version(
        api: &XdndApi,
        dpy: *mut c_void,
        win: c_ulong,
        aware_atom: c_ulong,
    ) -> Option<c_long> {
        let min_ver = LongExt::from_i64(3);
        // SAFETY: Reads `XdndAware` property on `win`.
        unsafe {
            read_single_long_prop(api, dpy, win, aware_atom, ANY_PROPERTY_TYPE)
                .filter(|&v| v >= min_ver)
        }
    }

    unsafe fn resolve_xdnd_proxy(
        api: &XdndApi,
        dpy: *mut c_void,
        win: c_ulong,
        proxy_atom: c_ulong,
    ) -> Option<c_ulong> {
        // SAFETY: Validates bidirectional `XdndProxy` linkage per XDND v5 spec.
        unsafe {
            let proxy =
                clong_to_ulong(read_single_long_prop(api, dpy, win, proxy_atom, XA_WINDOW)?);
            if proxy == NONE {
                return None;
            }
            let check = clong_to_ulong(read_single_long_prop(
                api, dpy, proxy, proxy_atom, XA_WINDOW,
            )?);
            (check == proxy).then_some(proxy)
        }
    }

    unsafe fn find_xdnd_target(
        api: &XdndApi,
        dpy: *mut c_void,
        root: c_ulong,
        root_x: c_int,
        root_y: c_int,
        aware_atom: c_ulong,
        proxy_atom: c_ulong,
    ) -> Option<(c_ulong, c_long)> {
        let max_ver = LongExt::from_i64(5);
        let mut cur = root;
        let mut best: Option<(c_ulong, c_long)> = None;
        for _ in 0..16 {
            let mut dst_x = 0;
            let mut dst_y = 0;
            let mut child: c_ulong = 0;
            // SAFETY: Walks down the X11 window hierarchy beneath `(root_x, root_y)`.
            let ok = unsafe {
                (api.translate_coordinates)(
                    dpy, root, cur, root_x, root_y, &mut dst_x, &mut dst_y, &mut child,
                )
            };
            if ok == 0 || child == NONE {
                break;
            }
            // SAFETY: Resolves optional `XdndProxy` and checks `XdndAware`.
            unsafe {
                let target = resolve_xdnd_proxy(api, dpy, child, proxy_atom).unwrap_or(child);
                if let Some(ver) = xdnd_aware_version(api, dpy, target, aware_atom) {
                    best = Some((target, ver.min(max_ver)));
                }
            }
            cur = child;
        }
        best
    }

    unsafe fn is_keycode_pressed(api: &XdndApi, dpy: *mut c_void, keycode: u8) -> bool {
        if keycode == 0 {
            return false;
        }
        let mut keymap = [0u8; 32];
        // SAFETY: `XQueryKeymap` writes 32 key-state bytes into `keymap`.
        unsafe {
            let _ = (api.query_keymap)(dpy, keymap.as_mut_ptr().cast());
        }
        x11_keymap_has_keycode(&keymap, keycode)
    }

    unsafe fn send_client_msg(
        api: &XdndApi,
        dpy: *mut c_void,
        target: c_ulong,
        msg_type: c_ulong,
        data: [c_long; 5],
    ) {
        let mut ev = XEvent {
            client: XClientMessageEvent {
                event_type: CLIENT_MESSAGE,
                _serial: 0,
                _send_event: 1,
                _display: dpy,
                _window: target,
                message_type: msg_type,
                _format: 32,
                data: XClientMessageData { l: data },
            },
        };
        // SAFETY: Sends a fully initialized 32-bit XDND `ClientMessage` to `target`.
        unsafe {
            let _ = (api.send_event)(dpy, target, 0, 0, &mut ev);
            let _ = (api.flush)(dpy);
        }
    }

    enum PreparedPayload {
        Text {
            bytes: Vec<u8>,
            uri_bytes: Option<Vec<u8>>,
        },
        Files {
            uri_bytes: Vec<u8>,
        },
        ImagePng {
            png_bytes: Vec<u8>,
            uri_bytes: Option<Vec<u8>>,
        },
    }

    pub fn start_xdnd_drag(data: &NativeDragData) -> NativeDragOutcome {
        let prepared = match data {
            NativeDragData::Text(text) => {
                if text.is_empty() {
                    return NativeDragOutcome::Cancelled;
                }
                let trimmed = text.trim();
                let uri_bytes = is_http_url(trimmed).then(|| format!("{trimmed}\r\n").into_bytes());
                PreparedPayload::Text {
                    bytes: text.as_bytes().to_vec(),
                    uri_bytes,
                }
            }
            NativeDragData::Files(paths) => {
                if paths.iter().all(|p| p.as_os_str().is_empty()) {
                    return NativeDragOutcome::Cancelled;
                }
                PreparedPayload::Files {
                    uri_bytes: encode_uri_list(paths).into_bytes(),
                }
            }
            NativeDragData::ImagePng {
                png_bytes,
                suggested_file_name,
            } => {
                if png_bytes.is_empty() {
                    return NativeDragOutcome::Cancelled;
                }
                let uri_bytes = stage_temp_drag_png(png_bytes, suggested_file_name)
                    .ok()
                    .map(|p| encode_uri_list(&[p]).into_bytes());
                PreparedPayload::ImagePng {
                    png_bytes: png_bytes.clone(),
                    uri_bytes,
                }
            }
        };

        let Some(api) = load_api() else {
            return NativeDragOutcome::Unsupported;
        };

        // SAFETY: Opens a private Display for the synchronous XDND drag loop; `XdndSessionCleanup`
        // guarantees pointer ungrab, source window destruction, and Display close on every exit path.
        unsafe {
            let dpy = (api.open_display)(null());
            if dpy.is_null() {
                return NativeDragOutcome::Unsupported;
            }
            let mut cleanup = XdndSessionCleanup {
                api,
                dpy,
                src_win: NONE,
                pointer_grabbed: false,
            };

            let root = (api.default_root_window)(dpy);
            let mut qr_root: c_ulong = 0;
            let mut qr_child: c_ulong = 0;
            let mut rx = 0;
            let mut ry = 0;
            let mut wx = 0;
            let mut wy = 0;
            let mut mask: c_uint = 0;
            let ptr_ok = (api.query_pointer)(
                dpy,
                root,
                &mut qr_root,
                &mut qr_child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            );
            if ptr_ok == 0 || (mask & BUTTON1_MASK) == 0 {
                return NativeDragOutcome::Cancelled;
            }

            let xdnd_aware = intern_atom(api, dpy, "XdndAware");
            let xdnd_proxy = intern_atom(api, dpy, "XdndProxy");
            let xdnd_selection = intern_atom(api, dpy, "XdndSelection");
            let xdnd_enter = intern_atom(api, dpy, "XdndEnter");
            let xdnd_type_list = intern_atom(api, dpy, "XdndTypeList");
            let xdnd_position = intern_atom(api, dpy, "XdndPosition");
            let xdnd_status = intern_atom(api, dpy, "XdndStatus");
            let xdnd_leave = intern_atom(api, dpy, "XdndLeave");
            let xdnd_drop = intern_atom(api, dpy, "XdndDrop");
            let xdnd_finished = intern_atom(api, dpy, "XdndFinished");
            let xdnd_action_copy = intern_atom(api, dpy, "XdndActionCopy");
            let targets_atom = intern_atom(api, dpy, "TARGETS");
            let uri_list_atom = intern_atom(api, dpy, "text/uri-list");
            let image_png_atom = intern_atom(api, dpy, "image/png");

            let mime_atoms: Vec<c_ulong> = match &prepared {
                PreparedPayload::Files { .. } => vec![uri_list_atom],
                PreparedPayload::ImagePng { uri_bytes, .. } => {
                    let mut atoms = vec![image_png_atom];
                    if uri_bytes.is_some() {
                        atoms.push(uri_list_atom);
                    }
                    atoms
                }
                PreparedPayload::Text { uri_bytes, .. } => {
                    let mut atoms = vec![
                        intern_atom(api, dpy, "UTF8_STRING"),
                        intern_atom(api, dpy, "text/plain;charset=utf-8"),
                        intern_atom(api, dpy, "text/plain;charset=UTF-8"),
                        intern_atom(api, dpy, "text/plain"),
                        intern_atom(api, dpy, "STRING"),
                    ];
                    if uri_bytes.is_some() {
                        atoms.push(uri_list_atom);
                    }
                    atoms
                }
            };

            let src_win = (api.create_simple_window)(dpy, root, -10, -10, 1, 1, 0, 0, 0);
            if src_win == NONE {
                return NativeDragOutcome::Unsupported;
            }
            cleanup.src_win = src_win;

            let _ = (api.change_property)(
                dpy,
                src_win,
                xdnd_type_list,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                mime_atoms.as_ptr().cast(),
                mime_atoms.len() as c_int,
            );
            let _ = (api.set_selection_owner)(dpy, xdnd_selection, src_win, CURRENT_TIME);
            let grab_status = (api.grab_pointer)(
                dpy,
                root,
                0,
                (BUTTON_PRESS_MASK | BUTTON_RELEASE_MASK | POINTER_MOTION_MASK) as c_uint,
                GRAB_MODE_ASYNC,
                GRAB_MODE_ASYNC,
                NONE,
                NONE,
                CURRENT_TIME,
            );
            if grab_status != 0 {
                return NativeDragOutcome::Cancelled;
            }
            cleanup.pointer_grabbed = true;

            let esc_keycode = (api.keysym_to_keycode)(dpy, ULongExt::from_u64(XK_ESCAPE));
            let mut current_target: Option<(c_ulong, c_long)> = None;
            let mut target_accepts = false;
            let mut drop_sent_at: Option<Instant> = None;
            let mut last_event_time: c_ulong = CURRENT_TIME;
            let mut outcome = NativeDragOutcome::Cancelled;
            let loop_started = Instant::now();

            let update_target_and_position =
                |mx: c_int,
                 my: c_int,
                 event_time: c_ulong,
                 current_target: &mut Option<(c_ulong, c_long)>,
                 target_accepts: &mut bool| {
                    let next_target =
                        find_xdnd_target(api, dpy, root, mx, my, xdnd_aware, xdnd_proxy);
                    if next_target.map(|t| t.0) != current_target.map(|t| t.0) {
                        if let Some((prev_win, _)) = *current_target {
                            send_client_msg(
                                api,
                                dpy,
                                prev_win,
                                xdnd_leave,
                                [ulong_to_clong(src_win), 0, 0, 0, 0],
                            );
                        }
                        *current_target = next_target;
                        *target_accepts = false;
                        if let Some((new_win, ver)) = *current_target {
                            let has_more: c_long = if mime_atoms.len() > 3 { 1 } else { 0 };
                            let flags = ((ver & 0xFF) << 24) | has_more;
                            send_client_msg(
                                api,
                                dpy,
                                new_win,
                                xdnd_enter,
                                [
                                    ulong_to_clong(src_win),
                                    flags,
                                    ulong_to_clong(mime_atoms.first().copied().unwrap_or(0)),
                                    ulong_to_clong(mime_atoms.get(1).copied().unwrap_or(0)),
                                    ulong_to_clong(mime_atoms.get(2).copied().unwrap_or(0)),
                                ],
                            );
                        }
                    }
                    if let Some((target_win, _)) = *current_target {
                        let packed_xy = LongExt::from_u32(pack_xdnd_position_xy(mx, my));
                        send_client_msg(
                            api,
                            dpy,
                            target_win,
                            xdnd_position,
                            [
                                ulong_to_clong(src_win),
                                0,
                                packed_xy,
                                ulong_to_clong(event_time),
                                ulong_to_clong(xdnd_action_copy),
                            ],
                        );
                    }
                };

            update_target_and_position(
                rx,
                ry,
                CURRENT_TIME,
                &mut current_target,
                &mut target_accepts,
            );

            let handle_selection_request = |req: XSelectionRequestEvent| {
                let prop = if req.property == NONE {
                    req.target
                } else {
                    req.property
                };
                let mut reply_prop = NONE;
                if req.target == targets_atom {
                    let mut supported = vec![targets_atom];
                    supported.extend_from_slice(&mime_atoms);
                    let _ = (api.change_property)(
                        dpy,
                        req.requestor,
                        prop,
                        XA_ATOM,
                        32,
                        PROP_MODE_REPLACE,
                        supported.as_ptr().cast(),
                        supported.len() as c_int,
                    );
                    reply_prop = prop;
                } else {
                    let bytes_opt: Option<&[u8]> = match &prepared {
                        PreparedPayload::Files { uri_bytes } if req.target == uri_list_atom => {
                            Some(uri_bytes.as_slice())
                        }
                        PreparedPayload::ImagePng {
                            png_bytes,
                            uri_bytes,
                        } => {
                            if req.target == image_png_atom {
                                Some(png_bytes.as_slice())
                            } else if req.target == uri_list_atom {
                                uri_bytes.as_deref()
                            } else {
                                None
                            }
                        }
                        PreparedPayload::Text { bytes, uri_bytes } => {
                            if req.target == uri_list_atom {
                                uri_bytes.as_deref()
                            } else if mime_atoms.contains(&req.target) {
                                Some(bytes.as_slice())
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    if let Some(payload) = bytes_opt {
                        let _ = (api.change_property)(
                            dpy,
                            req.requestor,
                            prop,
                            req.target,
                            8,
                            PROP_MODE_REPLACE,
                            payload.as_ptr(),
                            payload.len() as c_int,
                        );
                        reply_prop = prop;
                    }
                }
                let mut notify = XEvent {
                    sel_notify: XSelectionEvent {
                        event_type: SELECTION_NOTIFY,
                        _serial: 0,
                        _send_event: 1,
                        _display: dpy,
                        _requestor: req.requestor,
                        _selection: req.selection,
                        _target: req.target,
                        property: reply_prop,
                        _time: req.time,
                    },
                };
                let _ = (api.send_event)(dpy, req.requestor, 0, 0, &mut notify);
                let _ = (api.flush)(dpy);
            };

            loop {
                if loop_started.elapsed() > Duration::from_secs(60) {
                    break;
                }
                if let Some(sent_at) = drop_sent_at
                    && sent_at.elapsed() > XDND_DROP_FINISH_TIMEOUT
                {
                    break;
                }

                if (api.pending)(dpy) == 0 {
                    if drop_sent_at.is_none() {
                        if is_keycode_pressed(api, dpy, esc_keycode) {
                            if let Some((target_win, _)) = current_target {
                                send_client_msg(
                                    api,
                                    dpy,
                                    target_win,
                                    xdnd_leave,
                                    [ulong_to_clong(src_win), 0, 0, 0, 0],
                                );
                            }
                            outcome = NativeDragOutcome::Cancelled;
                            break;
                        }
                        let mut pmask: c_uint = 0;
                        let ok = (api.query_pointer)(
                            dpy,
                            root,
                            &mut qr_root,
                            &mut qr_child,
                            &mut rx,
                            &mut ry,
                            &mut wx,
                            &mut wy,
                            &mut pmask,
                        );
                        if ok != 0 && (pmask & BUTTON1_MASK) == 0 {
                            let _ = (api.ungrab_pointer)(dpy, CURRENT_TIME);
                            cleanup.pointer_grabbed = false;
                            if let Some((target_win, _)) = current_target {
                                if target_accepts {
                                    send_client_msg(
                                        api,
                                        dpy,
                                        target_win,
                                        xdnd_drop,
                                        [
                                            ulong_to_clong(src_win),
                                            0,
                                            ulong_to_clong(last_event_time),
                                            0,
                                            0,
                                        ],
                                    );
                                    drop_sent_at = Some(Instant::now());
                                    outcome = NativeDragOutcome::Accepted;
                                } else {
                                    send_client_msg(
                                        api,
                                        dpy,
                                        target_win,
                                        xdnd_leave,
                                        [ulong_to_clong(src_win), 0, 0, 0, 0],
                                    );
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(4));
                    continue;
                }

                let mut ev = std::mem::zeroed::<XEvent>();
                let _ = (api.next_event)(dpy, &mut ev);
                match ev.event_type {
                    MOTION_NOTIFY if drop_sent_at.is_none() => {
                        last_event_time = ev.motion.time;
                        update_target_and_position(
                            ev.motion.x_root,
                            ev.motion.y_root,
                            ev.motion.time,
                            &mut current_target,
                            &mut target_accepts,
                        );
                    }
                    BUTTON_PRESS if drop_sent_at.is_none() && ev.button.button == 3 => {
                        if let Some((target_win, _)) = current_target {
                            send_client_msg(
                                api,
                                dpy,
                                target_win,
                                xdnd_leave,
                                [ulong_to_clong(src_win), 0, 0, 0, 0],
                            );
                        }
                        outcome = NativeDragOutcome::Cancelled;
                        break;
                    }
                    BUTTON_RELEASE if drop_sent_at.is_none() && ev.button.button == 1 => {
                        let drop_ts = if ev.button.time != NONE {
                            ev.button.time
                        } else {
                            last_event_time
                        };
                        let _ = (api.ungrab_pointer)(dpy, CURRENT_TIME);
                        cleanup.pointer_grabbed = false;
                        if let Some((target_win, _)) = current_target {
                            if target_accepts {
                                send_client_msg(
                                    api,
                                    dpy,
                                    target_win,
                                    xdnd_drop,
                                    [ulong_to_clong(src_win), 0, ulong_to_clong(drop_ts), 0, 0],
                                );
                                drop_sent_at = Some(Instant::now());
                                outcome = NativeDragOutcome::Accepted;
                            } else {
                                send_client_msg(
                                    api,
                                    dpy,
                                    target_win,
                                    xdnd_leave,
                                    [ulong_to_clong(src_win), 0, 0, 0, 0],
                                );
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    CLIENT_MESSAGE => {
                        if ev.client.message_type == xdnd_status {
                            target_accepts = (ev.client.data.l[1] & 1) != 0;
                        } else if ev.client.message_type == xdnd_finished {
                            if (ev.client.data.l[1] & 1) != 0 || drop_sent_at.is_some() {
                                outcome = NativeDragOutcome::Accepted;
                            }
                            break;
                        }
                    }
                    SELECTION_REQUEST => {
                        handle_selection_request(ev.sel_req);
                    }
                    _ => {}
                }
            }

            tracing::debug!(?outcome, "Linux X11 XDND drag finished");
            outcome
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_plat_drag::{NativeDragData, NativeDragOutcome};

    pub fn start_xdnd_drag(data: &NativeDragData) -> NativeDragOutcome {
        match data {
            NativeDragData::Text(text) if text.is_empty() => NativeDragOutcome::Cancelled,
            NativeDragData::Files(paths) if paths.iter().all(|p| p.as_os_str().is_empty()) => {
                NativeDragOutcome::Cancelled
            }
            NativeDragData::ImagePng { png_bytes, .. } if png_bytes.is_empty() => {
                NativeDragOutcome::Cancelled
            }
            _ => NativeDragOutcome::Unsupported,
        }
    }
}

pub fn start_native_drag(data: &NativeDragData) -> NativeDragOutcome {
    imp::start_xdnd_drag(data)
}
