//! Dynamic `libX11.so.6` + `libXfixes.so.3` native X11 clipboard backend (`XInitThreads`,
//! `XFixesSelectSelectionInput` event watching, bounded `XConvertSelection` + `INCR` reading,
//! and resident background `CLIPBOARD` selection ownership) with zero third-party clipboard crate.

use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cbx_model::{ClipboardEventHandler, ClipboardPayload, ClipboardWatchMode, PlatformError};
use cbx_plat_clipboard::{
    CaptureGate, ClipboardBackend, ClipboardReadOutcome, ClipboardWatchSubscription,
    ForegroundWindowProbe, MAX_CLIP_TEXT_BYTES, NativeChangeProcessor, NativeClipboardProbe,
    RawClipboardData, SelfWriteSuppressor, classify_raw_clipboard_data, encode_uri_list_paths,
    is_linux_confidential_target_name, normalize_html_for_clipboard_write, parse_uri_list_paths,
    sleep_interruptible,
};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const POLLIN: i16 = 0x0001;

const XA_ATOM: c_ulong = 4;
const XA_STRING: c_ulong = 31;
const PROP_MODE_REPLACE: c_int = 0;
const PROPERTY_CHANGE_MASK: c_long = 1 << 22;
const PROPERTY_NEW_VALUE: c_int = 0;
const EVENT_PROPERTY_NOTIFY: c_int = 28;
const EVENT_SELECTION_CLEAR: c_int = 29;
const EVENT_SELECTION_REQUEST: c_int = 30;
const EVENT_SELECTION_NOTIFY: c_int = 31;
const XFIXES_SET_SELECTION_OWNER_NOTIFY_MASK: c_ulong = 1;

const SELECTION_TIMEOUT: Duration = Duration::from_millis(600);
const MAX_X11_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const X11_COALESCE_MS: u64 = 45;
const X11_FALLBACK_POLL_MS: u64 = 260;

type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

unsafe extern "C" fn x11_ignore_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
union XEvent {
    type_: c_int,
    selection: XSelectionEvent,
    selection_request: XSelectionRequestEvent,
    property: XPropertyEvent,
    pad: [c_long; 24],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XSelectionEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut c_void,
    requestor: c_ulong,
    selection: c_ulong,
    target: c_ulong,
    property: c_ulong,
    time: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XSelectionRequestEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut c_void,
    owner: c_ulong,
    requestor: c_ulong,
    selection: c_ulong,
    target: c_ulong,
    property: c_ulong,
    time: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XPropertyEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut c_void,
    window: c_ulong,
    atom: c_ulong,
    time: c_ulong,
    state: c_int,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
}

type XFixesQueryExtensionFn = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int;
type XFixesSelectSelectionInputFn = unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_ulong);

struct X11ClipboardApi {
    init_threads: unsafe extern "C" fn() -> c_int,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    connection_number: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
    intern_atom: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong,
    get_atom_name: unsafe extern "C" fn(*mut c_void, c_ulong) -> *mut c_char,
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
    select_input: unsafe extern "C" fn(*mut c_void, c_ulong, c_long) -> c_int,
    convert_selection:
        unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_ulong, c_ulong, c_ulong) -> c_int,
    get_selection_owner: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_ulong,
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
    delete_property: unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong) -> c_int,
    send_event: unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_long, *mut XEvent) -> c_int,
    pending: unsafe extern "C" fn(*mut c_void) -> c_int,
    next_event: unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    xfixes_query_extension: Option<XFixesQueryExtensionFn>,
    xfixes_select_selection_input: Option<XFixesSelectSelectionInputFn>,
}

// SAFETY: Resolved dynamic library function pointers remain valid for the process lifetime.
unsafe impl Send for X11ClipboardApi {}
// SAFETY: Function pointers are immutable after one-time initialization.
unsafe impl Sync for X11ClipboardApi {}

static X11_API: OnceLock<Option<X11ClipboardApi>> = OnceLock::new();
static X11_THREADS_ONCE: Once = Once::new();

fn ensure_xinitthreads(api: &X11ClipboardApi) {
    X11_THREADS_ONCE.call_once(|| {
        // SAFETY: `XInitThreads` is idempotent and must run prior to any `XOpenDisplay` call.
        unsafe {
            let _ = (api.init_threads)();
        }
    });
}

fn load_x11_api() -> Option<&'static X11ClipboardApi> {
    X11_API
        .get_or_init(|| {
            // SAFETY: Dynamically resolves `libX11.so.6` and optional `libXfixes.so.3` symbols once.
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

                let xfixes = dlopen(c"libXfixes.so.3".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
                let (xfixes_query_extension, xfixes_select_selection_input) = if !xfixes.is_null() {
                    let q = dlsym(xfixes, c"XFixesQueryExtension".as_ptr());
                    let s = dlsym(xfixes, c"XFixesSelectSelectionInput".as_ptr());
                    if !q.is_null() && !s.is_null() {
                        (
                            Some(std::mem::transmute::<*mut c_void, XFixesQueryExtensionFn>(
                                q,
                            )),
                            Some(std::mem::transmute::<
                                *mut c_void,
                                XFixesSelectSelectionInputFn,
                            >(s)),
                        )
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let api = X11ClipboardApi {
                    init_threads: sym!(c"XInitThreads", unsafe extern "C" fn() -> c_int),
                    open_display: sym!(
                        c"XOpenDisplay",
                        unsafe extern "C" fn(*const c_char) -> *mut c_void
                    ),
                    close_display: sym!(
                        c"XCloseDisplay",
                        unsafe extern "C" fn(*mut c_void) -> c_int
                    ),
                    default_root_window: sym!(
                        c"XDefaultRootWindow",
                        unsafe extern "C" fn(*mut c_void) -> c_ulong
                    ),
                    connection_number: sym!(
                        c"XConnectionNumber",
                        unsafe extern "C" fn(*mut c_void) -> c_int
                    ),
                    set_error_handler: sym!(
                        c"XSetErrorHandler",
                        unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>
                    ),
                    intern_atom: sym!(
                        c"XInternAtom",
                        unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong
                    ),
                    get_atom_name: sym!(
                        c"XGetAtomName",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> *mut c_char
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
                    select_input: sym!(
                        c"XSelectInput",
                        unsafe extern "C" fn(*mut c_void, c_ulong, c_long) -> c_int
                    ),
                    convert_selection: sym!(
                        c"XConvertSelection",
                        unsafe extern "C" fn(
                            *mut c_void,
                            c_ulong,
                            c_ulong,
                            c_ulong,
                            c_ulong,
                            c_ulong,
                        ) -> c_int
                    ),
                    get_selection_owner: sym!(
                        c"XGetSelectionOwner",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> c_ulong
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
                    delete_property: sym!(
                        c"XDeleteProperty",
                        unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong) -> c_int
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
                    pending: sym!(c"XPending", unsafe extern "C" fn(*mut c_void) -> c_int),
                    next_event: sym!(
                        c"XNextEvent",
                        unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int
                    ),
                    flush: sym!(c"XFlush", unsafe extern "C" fn(*mut c_void) -> c_int),
                    free: sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int),
                    xfixes_query_extension,
                    xfixes_select_selection_input,
                };

                ensure_xinitthreads(&api);
                static ERR_ONCE: Once = Once::new();
                ERR_ONCE.call_once(|| {
                    let _ = (api.set_error_handler)(Some(x11_ignore_error));
                });
                Some(api)
            }
        })
        .as_ref()
}

pub(super) fn detect_watch_mode() -> ClipboardWatchMode {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return ClipboardWatchMode::Unavailable;
    }
    let Some(api) = load_x11_api() else {
        return ClipboardWatchMode::Unavailable;
    };
    ensure_xinitthreads(api);
    // SAFETY: `XInitThreads` has run; verifies X11 server connectivity and closes immediately.
    unsafe {
        let dpy = (api.open_display)(null());
        if dpy.is_null() {
            return ClipboardWatchMode::Unavailable;
        }
        let _ = (api.close_display)(dpy);
    }
    ClipboardWatchMode::EventDriven
}

struct X11Session {
    api: &'static X11ClipboardApi,
    dpy: *mut c_void,
    win: c_ulong,
}

impl X11Session {
    fn open() -> Option<Self> {
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
            return None;
        }
        let api = load_x11_api()?;
        ensure_xinitthreads(api);
        // SAFETY: `XInitThreads` has been called; opens a dedicated Display and 1x1 hidden window.
        unsafe {
            let dpy = (api.open_display)(null());
            if dpy.is_null() {
                return None;
            }
            let root = (api.default_root_window)(dpy);
            let win = (api.create_simple_window)(dpy, root, -10, -10, 1, 1, 0, 0, 0);
            if win == 0 {
                let _ = (api.close_display)(dpy);
                return None;
            }
            let _ = (api.select_input)(dpy, win, PROPERTY_CHANGE_MASK);
            Some(Self { api, dpy, win })
        }
    }

    fn intern(&self, name: &str) -> Option<c_ulong> {
        let cstr = CString::new(name).ok()?;
        // SAFETY: `self.dpy` is a valid open Display and `cstr` is NUL-terminated.
        let atom = unsafe { (self.api.intern_atom)(self.dpy, cstr.as_ptr(), 0) };
        (atom != 0).then_some(atom)
    }

    fn wait_for_event_timeout(&self, timeout: Duration) -> Option<XEvent> {
        let deadline = Instant::now() + timeout;
        // SAFETY: Polls the X11 connection file descriptor so `XNextEvent` never blocks forever.
        unsafe {
            let fd = (self.api.connection_number)(self.dpy);
            loop {
                if (self.api.pending)(self.dpy) > 0 {
                    let mut ev = XEvent { pad: [0; 24] };
                    let _ = (self.api.next_event)(self.dpy, &mut ev);
                    return Some(ev);
                }
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                let _ = (self.api.flush)(self.dpy);
                let rem_ms = deadline.saturating_duration_since(now).as_millis().min(100) as c_int;
                let mut pfd = PollFd {
                    fd,
                    events: POLLIN,
                    revents: 0,
                };
                let _ = poll(&mut pfd, 1, rem_ms.max(1));
                if (self.api.pending)(self.dpy) > 0 {
                    let mut ev = XEvent { pad: [0; 24] };
                    let _ = (self.api.next_event)(self.dpy, &mut ev);
                    return Some(ev);
                }
            }
        }
    }

    fn request_selection_raw(
        &self,
        clipboard_atom: c_ulong,
        target_atom: c_ulong,
        prop_atom: c_ulong,
        incr_atom: c_ulong,
        max_bytes: usize,
    ) -> Option<(c_ulong, c_int, c_ulong, Vec<u8>)> {
        // SAFETY: Requests selection conversion into `prop_atom` on `self.win` and reads the reply
        // with bounded length and timeout, supporting both single-shot and `INCR` transfers.
        unsafe {
            let _ = (self.api.delete_property)(self.dpy, self.win, prop_atom);
            let _ = (self.api.convert_selection)(
                self.dpy,
                clipboard_atom,
                target_atom,
                prop_atom,
                self.win,
                0,
            );
            let _ = (self.api.flush)(self.dpy);

            let deadline = Instant::now() + SELECTION_TIMEOUT;
            loop {
                let rem = deadline.checked_duration_since(Instant::now())?;
                let ev = self.wait_for_event_timeout(rem)?;
                if ev.type_ == EVENT_SELECTION_NOTIFY
                    && ev.selection.selection == clipboard_atom
                    && ev.selection.target == target_atom
                {
                    if ev.selection.property == 0 {
                        return None;
                    }
                    break;
                }
            }

            let (actual_type, actual_format, nitems, first_bytes) =
                self.read_and_delete_property(prop_atom, max_bytes)?;
            if actual_type != incr_atom {
                return Some((actual_type, actual_format, nitems, first_bytes));
            }

            let mut accumulated = Vec::new();
            let mut elem_type = 0;
            let mut elem_format = 8;
            let mut total_items = 0;
            loop {
                let rem = deadline.checked_duration_since(Instant::now())?;
                let ev = self.wait_for_event_timeout(rem)?;
                if ev.type_ == EVENT_PROPERTY_NOTIFY
                    && ev.property.window == self.win
                    && ev.property.atom == prop_atom
                    && ev.property.state == PROPERTY_NEW_VALUE
                {
                    let Some((ty, fmt, items, chunk)) =
                        self.read_and_delete_property(prop_atom, max_bytes)
                    else {
                        break;
                    };
                    if chunk.is_empty() {
                        break;
                    }
                    elem_type = ty;
                    elem_format = fmt;
                    total_items += items;
                    let remaining_cap = max_bytes.saturating_sub(accumulated.len());
                    accumulated.extend_from_slice(&chunk[..chunk.len().min(remaining_cap)]);
                    if accumulated.len() >= max_bytes {
                        break;
                    }
                }
            }
            (!accumulated.is_empty()).then_some((elem_type, elem_format, total_items, accumulated))
        }
    }

    unsafe fn read_and_delete_property(
        &self,
        prop_atom: c_ulong,
        max_bytes: usize,
    ) -> Option<(c_ulong, c_int, c_ulong, Vec<u8>)> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut prop_ptr: *mut c_uchar = null_mut();
        let long_len = ((max_bytes / 4) + 16).min(i32::MAX as usize) as c_long;

        // SAFETY: Reads and deletes `prop_atom` on `self.win`; `prop_ptr` is freed via `XFree`.
        let rc = unsafe {
            (self.api.get_window_property)(
                self.dpy,
                self.win,
                prop_atom,
                0,
                long_len,
                1,
                0,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut prop_ptr,
            )
        };
        if rc != 0 || prop_ptr.is_null() {
            if !prop_ptr.is_null() {
                // SAFETY: Frees Xlib buffer when `get_window_property` returned a non-null pointer.
                unsafe {
                    let _ = (self.api.free)(prop_ptr.cast::<c_void>());
                }
            }
            return None;
        }
        let unit_size = match actual_format {
            8 => 1usize,
            16 => 2usize,
            32 => std::mem::size_of::<c_ulong>(),
            _ => 0usize,
        };
        let byte_len = (nitems as usize).saturating_mul(unit_size).min(max_bytes);
        // SAFETY: `prop_ptr` points to `nitems * unit_size` bytes allocated by Xlib.
        let bytes = if byte_len > 0 {
            unsafe { std::slice::from_raw_parts(prop_ptr, byte_len).to_vec() }
        } else {
            Vec::new()
        };
        // SAFETY: Releases the property buffer allocated by `XGetWindowProperty`.
        unsafe {
            let _ = (self.api.free)(prop_ptr.cast::<c_void>());
        }
        Some((actual_type, actual_format, nitems, bytes))
    }

    fn read_target_names(
        &self,
        clipboard_atom: c_ulong,
        targets_atom: c_ulong,
        prop_atom: c_ulong,
        incr_atom: c_ulong,
    ) -> Vec<String> {
        let Some((_, actual_format, nitems, raw)) =
            self.request_selection_raw(clipboard_atom, targets_atom, prop_atom, incr_atom, 65_536)
        else {
            return Vec::new();
        };
        if actual_format != 32 || nitems == 0 {
            return Vec::new();
        }
        let atom_size = std::mem::size_of::<c_ulong>();
        let count = (nitems as usize).min(raw.len() / atom_size).min(256);
        let mut names = Vec::with_capacity(count);
        for idx in 0..count {
            let mut atom_bytes = [0u8; std::mem::size_of::<c_ulong>()];
            atom_bytes.copy_from_slice(&raw[idx * atom_size..(idx + 1) * atom_size]);
            let atom = c_ulong::from_ne_bytes(atom_bytes);
            if atom == 0 {
                continue;
            }
            // SAFETY: `XGetAtomName` returns a heap C string freed immediately via `XFree`.
            unsafe {
                let name_ptr = (self.api.get_atom_name)(self.dpy, atom);
                if !name_ptr.is_null() {
                    let s = CStr::from_ptr(name_ptr).to_string_lossy().into_owned();
                    let _ = (self.api.free)(name_ptr.cast::<c_void>());
                    if !s.is_empty() {
                        names.push(s);
                    }
                }
            }
        }
        names
    }
}

impl Drop for X11Session {
    fn drop(&mut self) {
        // SAFETY: Destroys the session window and closes the X11 Display connection.
        unsafe {
            if self.win != 0 {
                let _ = (self.api.destroy_window)(self.dpy, self.win);
            }
            if !self.dpy.is_null() {
                let _ = (self.api.close_display)(self.dpy);
            }
        }
    }
}

pub(super) fn probe_x11_transaction(
    check_confidential: bool,
    source_app_name: Option<&str>,
    source_app_id: Option<&str>,
) -> NativeClipboardProbe {
    let Some(sess) = X11Session::open() else {
        return NativeClipboardProbe::Busy("X11 Display unavailable".to_owned());
    };
    let (Some(clip_atom), Some(targets_atom), Some(prop_atom), Some(incr_atom)) = (
        sess.intern("CLIPBOARD"),
        sess.intern("TARGETS"),
        sess.intern("CBX_SEL_DATA"),
        sess.intern("INCR"),
    ) else {
        return NativeClipboardProbe::Busy("X11 atom interning failed".to_owned());
    };

    // SAFETY: Queries whether any client currently owns `CLIPBOARD`.
    let owner = unsafe { (sess.api.get_selection_owner)(sess.dpy, clip_atom) };
    if owner == 0 {
        return NativeClipboardProbe::Ready {
            formats: Vec::new(),
            os_confidential: false,
            outcome: ClipboardReadOutcome::Empty,
        };
    }

    let formats = sess.read_target_names(clip_atom, targets_atom, prop_atom, incr_atom);
    if check_confidential && formats.iter().any(|f| is_linux_confidential_target_name(f)) {
        return NativeClipboardProbe::ConfidentialBlocked;
    }

    let read_mime = |mime: &str, limit: usize| -> Option<Vec<u8>> {
        let atom = sess.intern(mime)?;
        let (_, fmt, _, bytes) =
            sess.request_selection_raw(clip_atom, atom, prop_atom, incr_atom, limit)?;
        (fmt == 8 && !bytes.is_empty()).then_some(bytes)
    };

    let has_fmt = |needle: &str| formats.iter().any(|f| f.eq_ignore_ascii_case(needle));

    let files = if has_fmt("text/uri-list") {
        read_mime("text/uri-list", MAX_CLIP_TEXT_BYTES)
            .map(|b| parse_uri_list_paths(&String::from_utf8_lossy(&b)))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let plain_bytes = if formats.is_empty() || has_fmt("UTF8_STRING") {
        read_mime("UTF8_STRING", MAX_CLIP_TEXT_BYTES)
    } else {
        None
    }
    .or_else(|| {
        has_fmt("text/plain;charset=utf-8")
            .then(|| read_mime("text/plain;charset=utf-8", MAX_CLIP_TEXT_BYTES))
            .flatten()
    })
    .or_else(|| {
        (formats.is_empty() || has_fmt("text/plain") || has_fmt("STRING"))
            .then(|| {
                read_mime("text/plain", MAX_CLIP_TEXT_BYTES)
                    .or_else(|| read_mime("STRING", MAX_CLIP_TEXT_BYTES))
            })
            .flatten()
    });
    let plain_text = plain_bytes.map(|b| String::from_utf8_lossy(&b).into_owned());

    let html = has_fmt("text/html")
        .then(|| read_mime("text/html", MAX_CLIP_TEXT_BYTES))
        .flatten()
        .map(|b| String::from_utf8_lossy(&b).into_owned());

    let rtf = (has_fmt("text/rtf") || has_fmt("application/rtf"))
        .then(|| {
            read_mime("text/rtf", MAX_CLIP_TEXT_BYTES)
                .or_else(|| read_mime("application/rtf", MAX_CLIP_TEXT_BYTES))
        })
        .flatten()
        .map(|b| String::from_utf8_lossy(&b).into_owned());

    let native_png = has_fmt("image/png")
        .then(|| read_mime("image/png", MAX_X11_IMAGE_BYTES))
        .flatten();
    let has_image = native_png.is_some();

    let raw = RawClipboardData {
        formats: formats.clone(),
        files,
        atomic_text: None,
        plain_text,
        html,
        rtf,
        has_image,
        native_png,
        deferred_word_link_object: false,
    };
    let outcome =
        classify_raw_clipboard_data(raw, source_app_name, source_app_id, || None, || None);

    NativeClipboardProbe::Ready {
        formats,
        os_confidential: false,
        outcome,
    }
}

pub(super) fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
    match probe_x11_transaction(false, None, None) {
        NativeClipboardProbe::Ready {
            outcome: ClipboardReadOutcome::Captured(payload, _),
            ..
        } => Ok(Some(payload)),
        NativeClipboardProbe::Ready { .. } | NativeClipboardProbe::ConfidentialBlocked => Ok(None),
        NativeClipboardProbe::Busy(err) => Err(PlatformError::Clipboard(err)),
    }
}

enum OwnerCommand {
    Claim(
        BTreeMap<String, Vec<u8>>,
        mpsc::SyncSender<Result<(), String>>,
    ),
    Clear(mpsc::SyncSender<Result<(), String>>),
}

fn selection_owner_sender() -> Result<&'static Mutex<mpsc::Sender<OwnerCommand>>, PlatformError> {
    static OWNER_TX: OnceLock<Option<Mutex<mpsc::Sender<OwnerCommand>>>> = OnceLock::new();
    OWNER_TX
        .get_or_init(|| {
            let (tx, rx) = mpsc::channel::<OwnerCommand>();
            thread::Builder::new()
                .name("cbx-x11-selection-owner".to_owned())
                .spawn(move || run_selection_owner_loop(rx))
                .ok()?;
            Some(Mutex::new(tx))
        })
        .as_ref()
        .ok_or_else(|| PlatformError::Clipboard("spawn X11 selection owner failed".to_owned()))
}

fn run_selection_owner_loop(rx: mpsc::Receiver<OwnerCommand>) {
    let Some(sess) = X11Session::open() else {
        while let Ok(cmd) = rx.recv() {
            let reply = match cmd {
                OwnerCommand::Claim(_, r) | OwnerCommand::Clear(r) => r,
            };
            let _ = reply.send(Err("X11 Display unavailable".to_owned()));
        }
        return;
    };
    let Some(clip_atom) = sess.intern("CLIPBOARD") else {
        return;
    };
    let Some(targets_atom) = sess.intern("TARGETS") else {
        return;
    };

    let mut active_map: BTreeMap<c_ulong, Vec<u8>> = BTreeMap::new();
    // SAFETY: Event loop servicing `OwnerCommand` updates and X11 `SelectionRequest` messages.
    unsafe {
        let fd = (sess.api.connection_number)(sess.dpy);
        loop {
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    OwnerCommand::Claim(string_targets, reply) => {
                        active_map.clear();
                        for (mime, data) in string_targets {
                            if let Some(atom) = sess.intern(&mime) {
                                active_map.insert(atom, data);
                            }
                        }
                        let _ = (sess.api.set_selection_owner)(sess.dpy, clip_atom, sess.win, 0);
                        let _ = (sess.api.flush)(sess.dpy);
                        let _ = reply.send(Ok(()));
                    }
                    OwnerCommand::Clear(reply) => {
                        active_map.clear();
                        let _ = (sess.api.set_selection_owner)(sess.dpy, clip_atom, 0, 0);
                        let _ = (sess.api.flush)(sess.dpy);
                        let _ = reply.send(Ok(()));
                    }
                }
            }

            while (sess.api.pending)(sess.dpy) > 0 {
                let mut ev = XEvent { pad: [0; 24] };
                let _ = (sess.api.next_event)(sess.dpy, &mut ev);
                if ev.type_ == EVENT_SELECTION_CLEAR && ev.selection.selection == clip_atom {
                    active_map.clear();
                } else if ev.type_ == EVENT_SELECTION_REQUEST {
                    let req = ev.selection_request;
                    let out_prop = if req.property != 0 {
                        req.property
                    } else {
                        req.target
                    };
                    let mut granted_prop = 0;

                    if req.selection == clip_atom && out_prop != 0 {
                        if req.target == targets_atom {
                            let mut atoms: Vec<c_ulong> = Vec::with_capacity(active_map.len() + 1);
                            atoms.push(targets_atom);
                            atoms.extend(active_map.keys().copied());
                            let _ = (sess.api.change_property)(
                                sess.dpy,
                                req.requestor,
                                out_prop,
                                XA_ATOM,
                                32,
                                PROP_MODE_REPLACE,
                                atoms.as_ptr().cast::<c_uchar>(),
                                atoms.len() as c_int,
                            );
                            granted_prop = out_prop;
                        } else if let Some(bytes) = active_map.get(&req.target) {
                            let prop_type = if req.target == XA_STRING {
                                XA_STRING
                            } else {
                                req.target
                            };
                            let _ = (sess.api.change_property)(
                                sess.dpy,
                                req.requestor,
                                out_prop,
                                prop_type,
                                8,
                                PROP_MODE_REPLACE,
                                bytes.as_ptr(),
                                bytes.len().min(i32::MAX as usize) as c_int,
                            );
                            granted_prop = out_prop;
                        }
                    }

                    let mut notify = XEvent {
                        selection: XSelectionEvent {
                            type_: EVENT_SELECTION_NOTIFY,
                            serial: 0,
                            send_event: 1,
                            display: sess.dpy,
                            requestor: req.requestor,
                            selection: req.selection,
                            target: req.target,
                            property: granted_prop,
                            time: req.time,
                        },
                    };
                    let _ = (sess.api.send_event)(sess.dpy, req.requestor, 0, 0, &mut notify);
                    let _ = (sess.api.flush)(sess.dpy);
                }
            }

            let mut pfd = PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            };
            let _ = poll(&mut pfd, 1, 45);
        }
    }
}

pub(super) fn write_payload(payload: &ClipboardPayload) -> Result<(), PlatformError> {
    let mut map = BTreeMap::new();
    match payload {
        ClipboardPayload::Text { plain } => {
            let b = plain.as_bytes().to_vec();
            map.insert("UTF8_STRING".to_owned(), b.clone());
            map.insert("text/plain;charset=utf-8".to_owned(), b.clone());
            map.insert("text/plain".to_owned(), b.clone());
            map.insert("STRING".to_owned(), b);
        }
        ClipboardPayload::RichText { plain, html, rtf } => {
            let b = plain.as_bytes().to_vec();
            map.insert("UTF8_STRING".to_owned(), b.clone());
            map.insert("text/plain;charset=utf-8".to_owned(), b.clone());
            map.insert("text/plain".to_owned(), b);
            if let Some(h) = html {
                let clean = normalize_html_for_clipboard_write(h);
                if !clean.is_empty() {
                    map.insert("text/html".to_owned(), clean.into_bytes());
                }
            }
            if let Some(r) = rtf
                && !r.is_empty()
            {
                let rb = r.as_bytes().to_vec();
                map.insert("text/rtf".to_owned(), rb.clone());
                map.insert("application/rtf".to_owned(), rb);
            }
        }
        ClipboardPayload::Image { png_bytes, .. } => {
            map.insert("image/png".to_owned(), png_bytes.clone());
        }
        ClipboardPayload::Files { paths } => {
            let uri_list = encode_uri_list_paths(paths);
            let joined = paths.join("\n").into_bytes();
            map.insert("text/uri-list".to_owned(), uri_list.into_bytes());
            map.insert("UTF8_STRING".to_owned(), joined.clone());
            map.insert("text/plain;charset=utf-8".to_owned(), joined);
        }
    }

    let sender_lock = selection_owner_sender()?;
    let tx = sender_lock
        .lock()
        .map_err(|_| PlatformError::Clipboard("X11 owner channel poisoned".to_owned()))?
        .clone();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    tx.send(OwnerCommand::Claim(map, reply_tx))
        .map_err(|err| PlatformError::Clipboard(format!("send X11 claim failed: {err}")))?;
    reply_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|err| PlatformError::Clipboard(format!("X11 claim timeout: {err}")))?
        .map_err(PlatformError::Clipboard)
}

pub(super) fn clear_clipboard() -> Result<(), PlatformError> {
    let sender_lock = selection_owner_sender()?;
    let tx = sender_lock
        .lock()
        .map_err(|_| PlatformError::Clipboard("X11 owner channel poisoned".to_owned()))?
        .clone();
    let (reply_tx, reply_rx) = mpsc::sync_channel(1);
    tx.send(OwnerCommand::Clear(reply_tx))
        .map_err(|err| PlatformError::Clipboard(format!("send X11 clear failed: {err}")))?;
    reply_rx
        .recv_timeout(Duration::from_secs(2))
        .map_err(|err| PlatformError::Clipboard(format!("X11 clear timeout: {err}")))?
        .map_err(PlatformError::Clipboard)
}

struct X11WatcherSubscription {
    stop_flag: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl ClipboardWatchSubscription for X11WatcherSubscription {
    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for X11WatcherSubscription {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(super) fn start_native_watcher(
    backend: Arc<dyn ClipboardBackend>,
    gate: CaptureGate,
    suppressor: SelfWriteSuppressor,
    foreground_probe: ForegroundWindowProbe,
    on_event: ClipboardEventHandler,
) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
    if detect_watch_mode() == ClipboardWatchMode::Unavailable {
        return Err(PlatformError::Unsupported(
            "X11 DISPLAY is unavailable for clipboard watching".to_owned(),
        ));
    }

    let processor =
        NativeChangeProcessor::new(backend, gate, suppressor, foreground_probe, on_event);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop_flag);

    let handle = thread::Builder::new()
        .name("cbx-x11-clipboard-watcher".to_owned())
        .spawn(move || {
            let Some(sess) = X11Session::open() else {
                return;
            };
            let Some(clip_atom) = sess.intern("CLIPBOARD") else {
                return;
            };

            // SAFETY: Subscribes to `XFixesSetSelectionOwnerNotifyMask` on the root window when
            // `libXfixes.so.3` and the server-side XFIXES extension are present.
            let xfixes_event_base = unsafe {
                if let (Some(query_fn), Some(select_fn)) = (
                    sess.api.xfixes_query_extension,
                    sess.api.xfixes_select_selection_input,
                ) {
                    let mut ev_base: c_int = 0;
                    let mut err_base: c_int = 0;
                    if query_fn(sess.dpy, &mut ev_base, &mut err_base) != 0 {
                        let root = (sess.api.default_root_window)(sess.dpy);
                        select_fn(
                            sess.dpy,
                            root,
                            clip_atom,
                            XFIXES_SET_SELECTION_OWNER_NOTIFY_MASK,
                        );
                        let _ = (sess.api.flush)(sess.dpy);
                        Some(ev_base)
                    } else {
                        None
                    }
                } else {
                    None
                }
            };

            if let Some(ev_base) = xfixes_event_base {
                // SAFETY: Polls X11 connection FD with 120ms wakeup slices for responsive shutdown.
                unsafe {
                    let fd = (sess.api.connection_number)(sess.dpy);
                    while !worker_stop.load(Ordering::Acquire) {
                        let mut pfd = PollFd {
                            fd,
                            events: POLLIN,
                            revents: 0,
                        };
                        if (sess.api.pending)(sess.dpy) == 0 {
                            let _ = poll(&mut pfd, 1, 120);
                        }
                        if worker_stop.load(Ordering::Acquire) {
                            break;
                        }
                        let mut changed = false;
                        while (sess.api.pending)(sess.dpy) > 0 {
                            let mut ev = XEvent { pad: [0; 24] };
                            let _ = (sess.api.next_event)(sess.dpy, &mut ev);
                            if ev.type_ == ev_base {
                                changed = true;
                            }
                        }
                        if changed {
                            if !sleep_interruptible(&worker_stop, X11_COALESCE_MS) {
                                break;
                            }
                            while (sess.api.pending)(sess.dpy) > 0 {
                                let mut ev = XEvent { pad: [0; 24] };
                                let _ = (sess.api.next_event)(sess.dpy, &mut ev);
                            }
                            processor.process_change(X11_COALESCE_MS, probe_x11_transaction);
                        }
                    }
                }
            } else {
                // SAFETY: Fallback owner polling when `libXfixes.so.3` is absent on minimal systems.
                unsafe {
                    let mut last_owner = (sess.api.get_selection_owner)(sess.dpy, clip_atom);
                    while !worker_stop.load(Ordering::Acquire) {
                        if !sleep_interruptible(&worker_stop, X11_FALLBACK_POLL_MS) {
                            break;
                        }
                        let owner = (sess.api.get_selection_owner)(sess.dpy, clip_atom);
                        if owner != last_owner {
                            last_owner = owner;
                            if owner != 0 {
                                processor.process_change(0, probe_x11_transaction);
                            }
                        }
                    }
                }
            }
        })
        .map_err(|err| {
            PlatformError::Clipboard(format!("spawn X11 clipboard watcher failed: {err}"))
        })?;

    Ok(Box::new(X11WatcherSubscription {
        stop_flag,
        worker: Mutex::new(Some(handle)),
    }))
}
