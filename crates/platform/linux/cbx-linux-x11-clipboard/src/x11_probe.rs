//! Minimal `dlopen("libX11.so.6")` probe for X11 `CLIPBOARD` selection ownership and
//! `TARGETS` confidential-marker scanning (`x-kde-passwordManagerHint` and peers).

use std::ffi::{CStr, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use crate::privacy::is_linux_confidential_target_name;

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const NONE: c_ulong = 0;
const CURRENT_TIME: c_ulong = 0;
const XA_ATOM: c_ulong = 4;
const XA_CARDINAL: c_ulong = 6;
const SELECTION_NOTIFY: c_int = 31;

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
    fn to_usize(self) -> usize;
}

impl ULongExt for u64 {
    fn to_u64(self) -> u64 {
        self
    }
    fn to_usize(self) -> usize {
        self as usize
    }
}

impl ULongExt for u32 {
    fn to_u64(self) -> u64 {
        u64::from(self)
    }
    fn to_usize(self) -> usize {
        self as usize
    }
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
    sel_notify: XSelectionEvent,
    _pad: [c_long; 24],
}

struct X11ClipProbeApi {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    intern_atom: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong,
    get_atom_name: unsafe extern "C" fn(*mut c_void, c_ulong) -> *mut c_char,
    get_selection_owner: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_ulong,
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
    convert_selection:
        unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_ulong, c_ulong, c_ulong) -> c_int,
    pending: unsafe extern "C" fn(*mut c_void) -> c_int,
    next_event: unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
}

// SAFETY: Dynamic library symbols remain immutable and valid for process lifetime.
unsafe impl Send for X11ClipProbeApi {}
// SAFETY: Shared Display access is serialized by `OWNER_CONN`.
unsafe impl Sync for X11ClipProbeApi {}

struct OwnerQueryConn {
    api: &'static X11ClipProbeApi,
    dpy: *mut c_void,
    clipboard_atom: c_ulong,
    wm_pid_atom: c_ulong,
}

// SAFETY: Exclusively owned inside `OWNER_CONN`.
unsafe impl Send for OwnerQueryConn {}

impl Drop for OwnerQueryConn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: Closes Display opened in `with_owner_conn`.
            unsafe {
                let _ = (self.api.close_display)(self.dpy);
            }
            self.dpy = null_mut();
        }
    }
}

static PROBE_API: OnceLock<Option<X11ClipProbeApi>> = OnceLock::new();
static OWNER_CONN: Mutex<Option<OwnerQueryConn>> = Mutex::new(None);

fn load_api() -> Option<&'static X11ClipProbeApi> {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return None;
    }
    PROBE_API
        .get_or_init(|| {
            // SAFETY: Loads minimal X11 clipboard selection symbols from `libX11.so.6` and
            // registers a non-fatal error handler.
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
                let api = X11ClipProbeApi {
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
                    get_atom_name: sym!(
                        c"XGetAtomName",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> *mut c_char
                    ),
                    get_selection_owner: sym!(
                        c"XGetSelectionOwner",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> c_ulong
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

fn with_owner_conn<R>(f: impl FnOnce(&mut OwnerQueryConn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = OWNER_CONN.lock().ok()?;
    if guard.is_none() {
        // SAFETY: Opens one persistent Display serialized by `OWNER_CONN`.
        let dpy = unsafe { (api.open_display)(null()) };
        if dpy.is_null() {
            return None;
        }
        // SAFETY: `dpy` is open and C literals are NUL-terminated.
        let (clipboard_atom, wm_pid_atom) = unsafe {
            (
                (api.intern_atom)(dpy, c"CLIPBOARD".as_ptr(), 0),
                (api.intern_atom)(dpy, c"_NET_WM_PID".as_ptr(), 0),
            )
        };
        *guard = Some(OwnerQueryConn {
            api,
            dpy,
            clipboard_atom,
            wm_pid_atom,
        });
    }
    guard.as_mut().map(f)
}

impl OwnerQueryConn {
    fn clipboard_owner(&self) -> c_ulong {
        // SAFETY: Read-only `XGetSelectionOwner` query.
        unsafe { (self.api.get_selection_owner)(self.dpy, self.clipboard_atom) }
    }

    fn window_pid(&self, win: c_ulong) -> Option<u32> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Queries 1-item `_NET_WM_PID` property and immediately frees Xlib buffer.
        let status = unsafe {
            (self.api.get_window_property)(
                self.dpy,
                win,
                self.wm_pid_atom,
                0,
                1,
                0,
                XA_CARDINAL,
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
        let pid = if actual_format == 32 && nitems >= 1 {
            // SAFETY: Reads one `c_ulong` using `read_unaligned`.
            let val = unsafe { std::ptr::read_unaligned(data.cast::<c_ulong>()) };
            u32::try_from(ULongExt::to_u64(val)).ok().filter(|&p| p > 0)
        } else {
            None
        };
        // SAFETY: Frees Xlib buffer.
        unsafe {
            let _ = (self.api.free)(data.cast());
        }
        pid
    }
}

/// Returns the current X11 `CLIPBOARD` selection owner window ID (`0` if empty or X11 unavailable).
pub fn query_clipboard_owner_xid() -> Option<u64> {
    with_owner_conn(|conn| ULongExt::to_u64(conn.clipboard_owner()))
}

/// Probes X11 `CLIPBOARD` `TARGETS` for password-manager confidentiality markers.
///
/// Uses an isolated transient Display for the `SelectionNotify` round-trip (60ms ceiling)
/// after verifying `CLIPBOARD` is owned by an external process.
pub fn probe_clipboard_confidential_targets() -> bool {
    let external_owner = with_owner_conn(|conn| {
        let owner = conn.clipboard_owner();
        if owner == NONE {
            return false;
        }
        conn.window_pid(owner) != Some(std::process::id())
    })
    .unwrap_or(false);
    if !external_owner {
        return false;
    }

    let Some(api) = load_api() else {
        return false;
    };

    // SAFETY: Uses a private transient Display for the 60ms `SelectionNotify` probe and always
    // destroys the probe window and closes the Display before returning.
    unsafe {
        let dpy = (api.open_display)(null());
        if dpy.is_null() {
            return false;
        }
        let root = (api.default_root_window)(dpy);
        let clipboard_atom = (api.intern_atom)(dpy, c"CLIPBOARD".as_ptr(), 0);
        let targets_atom = (api.intern_atom)(dpy, c"TARGETS".as_ptr(), 0);
        let prop_atom = (api.intern_atom)(dpy, c"CLIPBOARDX_TARGETS_PROBE".as_ptr(), 0);
        let probe = (api.create_simple_window)(dpy, root, -10, -10, 1, 1, 0, 0, 0);
        if probe == NONE {
            let _ = (api.close_display)(dpy);
            return false;
        }

        let _ = (api.convert_selection)(
            dpy,
            clipboard_atom,
            targets_atom,
            prop_atom,
            probe,
            CURRENT_TIME,
        );
        let _ = (api.flush)(dpy);

        let deadline = Instant::now() + Duration::from_millis(60);
        let mut found_confidential = false;
        while Instant::now() < deadline {
            if (api.pending)(dpy) == 0 {
                std::thread::sleep(Duration::from_millis(2));
                continue;
            }
            let mut ev = std::mem::zeroed::<XEvent>();
            let _ = (api.next_event)(dpy, &mut ev);
            if ev.event_type == SELECTION_NOTIFY {
                if ev.sel_notify.property != NONE {
                    let mut actual_type: c_ulong = 0;
                    let mut actual_format: c_int = 0;
                    let mut nitems: c_ulong = 0;
                    let mut bytes_after: c_ulong = 0;
                    let mut data: *mut c_uchar = null_mut();
                    let status = (api.get_window_property)(
                        dpy,
                        probe,
                        prop_atom,
                        0,
                        1024,
                        0,
                        XA_ATOM,
                        &mut actual_type,
                        &mut actual_format,
                        &mut nitems,
                        &mut bytes_after,
                        &mut data,
                    );
                    if status == 0 && !data.is_null() {
                        if actual_format == 32 && nitems > 0 {
                            let step = std::mem::size_of::<c_ulong>();
                            for i in 0..ULongExt::to_usize(nitems) {
                                let atom_id =
                                    std::ptr::read_unaligned(data.add(i * step).cast::<c_ulong>());
                                let name_ptr = (api.get_atom_name)(dpy, atom_id);
                                if !name_ptr.is_null() {
                                    let name = CStr::from_ptr(name_ptr).to_string_lossy();
                                    let hit = is_linux_confidential_target_name(&name);
                                    let _ = (api.free)(name_ptr.cast());
                                    if hit {
                                        found_confidential = true;
                                        break;
                                    }
                                }
                            }
                        }
                        let _ = (api.free)(data.cast());
                    }
                }
                break;
            }
        }
        let _ = (api.destroy_window)(dpy, probe);
        let _ = (api.close_display)(dpy);
        found_confidential
    }
}
