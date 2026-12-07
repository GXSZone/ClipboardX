//! Minimal dynamic `libX11.so.6` and `libXrandr.so.2` FFI bindings for X11 focus and popups.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

use cbx_model::ScreenRect;

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const CURRENT_TIME: c_ulong = 0;
const NONE: c_ulong = 0;
const ANY_PROPERTY_TYPE: c_ulong = 0;
const REVERT_TO_POINTER_ROOT: c_int = 1;
const CLIENT_MESSAGE: c_int = 33;
const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;

const XA_ATOM: c_ulong = 4;
pub(crate) const XA_CARDINAL: c_ulong = 6;
pub(crate) const XA_WINDOW: c_ulong = 33;

type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

unsafe extern "C" fn x11_ignore_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

trait X11ULongExt: Copy {
    fn to_u64(self) -> u64;
    fn from_u64(v: u64) -> Self;
    fn to_usize(self) -> usize;
    fn from_usize(v: usize) -> Self;
}

impl X11ULongExt for u64 {
    fn to_u64(self) -> u64 {
        self
    }

    fn from_u64(v: u64) -> Self {
        v
    }

    fn to_usize(self) -> usize {
        self as usize
    }

    fn from_usize(v: usize) -> Self {
        v as u64
    }
}

impl X11ULongExt for u32 {
    fn to_u64(self) -> u64 {
        u64::from(self)
    }

    fn from_u64(v: u64) -> Self {
        v as u32
    }

    fn to_usize(self) -> usize {
        self as usize
    }

    fn from_usize(v: usize) -> Self {
        v as u32
    }
}

trait X11LongExt: Copy {
    fn from_i64(v: i64) -> Self;
}

impl X11LongExt for i64 {
    fn from_i64(v: i64) -> Self {
        v
    }
}

impl X11LongExt for i32 {
    fn from_i64(v: i64) -> Self {
        v as i32
    }
}

pub(crate) fn ulong_to_u64(v: c_ulong) -> u64 {
    X11ULongExt::to_u64(v)
}

pub(crate) fn u64_to_ulong(v: u64) -> c_ulong {
    X11ULongExt::from_u64(v)
}

pub(crate) fn ulong_to_usize(v: c_ulong) -> usize {
    X11ULongExt::to_usize(v)
}

pub(crate) fn usize_to_ulong(v: usize) -> c_ulong {
    X11ULongExt::from_usize(v)
}

fn ulong_to_clong(v: c_ulong) -> c_long {
    X11LongExt::from_i64(ulong_to_u64(v) as i64)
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
union XEvent {
    client: XClientMessageEvent,
    _pad: [c_long; 24],
}

#[repr(C)]
struct XrrMonitorInfo {
    _name: c_ulong,
    _primary: c_int,
    _automatic: c_int,
    _noutput: c_int,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    _mwidth: c_int,
    _mheight: c_int,
    _outputs: *mut c_ulong,
}

type XrrGetMonitorsFn =
    unsafe extern "C" fn(*mut c_void, c_ulong, c_int, *mut c_int) -> *mut XrrMonitorInfo;
type XrrFreeMonitorsFn = unsafe extern "C" fn(*mut XrrMonitorInfo);

struct FocusX11Api {
    init_threads: unsafe extern "C" fn() -> c_int,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    default_screen: unsafe extern "C" fn(*mut c_void) -> c_int,
    display_width: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    display_height: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    intern_atom: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong,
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
    get_geometry: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        *mut c_ulong,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> c_int,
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
    move_resize_window:
        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_int, c_uint, c_uint) -> c_int,
    raise_window: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
    map_raised: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
    unmap_window: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
    set_input_focus: unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_ulong) -> c_int,
    get_input_focus: unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int,
    send_event: unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_long, *mut XEvent) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    xrr_get_monitors: Option<XrrGetMonitorsFn>,
    xrr_free_monitors: Option<XrrFreeMonitorsFn>,
}

// SAFETY: Resolved dynamic library function pointers remain immutable for the process lifetime.
unsafe impl Send for FocusX11Api {}
// SAFETY: Function pointers are stateless; `Display*` access is serialized behind `Mutex`.
unsafe impl Sync for FocusX11Api {}

pub(crate) struct FocusX11Conn {
    api: &'static FocusX11Api,
    dpy: *mut c_void,
    atoms: HashMap<&'static str, c_ulong>,
}

// SAFETY: `FocusX11Conn` is exclusively owned inside `FOCUS_SESSION`'s `Mutex`.
unsafe impl Send for FocusX11Conn {}

impl Drop for FocusX11Conn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: Closes the X11 Display connection opened in `open_x11_display`.
            unsafe {
                let _ = (self.api.close_display)(self.dpy);
            }
            self.dpy = null_mut();
        }
    }
}

static FOCUS_API: OnceLock<Option<FocusX11Api>> = OnceLock::new();
static FOCUS_SESSION: Mutex<Option<FocusX11Conn>> = Mutex::new(None);
static X11_THREADS_INIT: Once = Once::new();

fn has_display_env() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn ensure_x11_threads_initialized(api: &FocusX11Api) {
    X11_THREADS_INIT.call_once(|| {
        // SAFETY: `XInitThreads` is idempotent in libX11 and runs before any `XOpenDisplay`.
        unsafe {
            let _ = (api.init_threads)();
        }
    });
}

fn open_x11_display(api: &FocusX11Api) -> *mut c_void {
    ensure_x11_threads_initialized(api);
    // SAFETY: `XInitThreads` has been called above; opens the default `$DISPLAY`.
    unsafe { (api.open_display)(null()) }
}

fn load_api() -> Option<&'static FocusX11Api> {
    if !has_display_env() {
        return None;
    }
    FOCUS_API
        .get_or_init(|| {
            // SAFETY: Dynamically resolves `libX11.so.6` and optional `libXrandr.so.2` symbols once.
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

                let xrr = dlopen(c"libXrandr.so.2".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
                let (xrr_get_monitors, xrr_free_monitors) = if !xrr.is_null() {
                    let g = dlsym(xrr, c"XRRGetMonitors".as_ptr());
                    let f = dlsym(xrr, c"XRRFreeMonitors".as_ptr());
                    if !g.is_null() && !f.is_null() {
                        (
                            Some(std::mem::transmute::<*mut c_void, XrrGetMonitorsFn>(g)),
                            Some(std::mem::transmute::<*mut c_void, XrrFreeMonitorsFn>(f)),
                        )
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let api = FocusX11Api {
                    init_threads: sym!(c"XInitThreads", unsafe extern "C" fn() -> c_int),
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
                    default_screen: sym!(
                        c"XDefaultScreen",
                        unsafe extern "C" fn(*mut c_void) -> c_int
                    ),
                    display_width: sym!(
                        c"XDisplayWidth",
                        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
                    ),
                    display_height: sym!(
                        c"XDisplayHeight",
                        unsafe extern "C" fn(*mut c_void, c_int) -> c_int
                    ),
                    intern_atom: sym!(
                        c"XInternAtom",
                        unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong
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
                    get_geometry: sym!(
                        c"XGetGeometry",
                        unsafe extern "C" fn(
                            *mut c_void,
                            c_ulong,
                            *mut c_ulong,
                            *mut c_int,
                            *mut c_int,
                            *mut c_uint,
                            *mut c_uint,
                            *mut c_uint,
                            *mut c_uint,
                        ) -> c_int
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
                    move_resize_window: sym!(
                        c"XMoveResizeWindow",
                        unsafe extern "C" fn(
                            *mut c_void,
                            c_ulong,
                            c_int,
                            c_int,
                            c_uint,
                            c_uint,
                        ) -> c_int
                    ),
                    raise_window: sym!(
                        c"XRaiseWindow",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int
                    ),
                    map_raised: sym!(
                        c"XMapRaised",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int
                    ),
                    unmap_window: sym!(
                        c"XUnmapWindow",
                        unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int
                    ),
                    set_input_focus: sym!(
                        c"XSetInputFocus",
                        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_ulong) -> c_int
                    ),
                    get_input_focus: sym!(
                        c"XGetInputFocus",
                        unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int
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
                    flush: sym!(c"XFlush", unsafe extern "C" fn(*mut c_void) -> c_int),
                    free: sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int),
                    xrr_get_monitors,
                    xrr_free_monitors,
                };

                ensure_x11_threads_initialized(&api);
                static INSTALL_ERR_HANDLER: Once = Once::new();
                INSTALL_ERR_HANDLER.call_once(|| {
                    let _ = (api.set_error_handler)(Some(x11_ignore_error));
                });
                Some(api)
            }
        })
        .as_ref()
}

pub(crate) fn with_x11<R>(f: impl FnOnce(&mut FocusX11Conn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = FOCUS_SESSION.lock().ok()?;
    if guard.is_none() {
        let dpy = open_x11_display(api);
        if dpy.is_null() {
            return None;
        }
        *guard = Some(FocusX11Conn {
            api,
            dpy,
            atoms: HashMap::with_capacity(20),
        });
    }
    guard.as_mut().map(f)
}

impl FocusX11Conn {
    pub(crate) fn root(&self) -> c_ulong {
        // SAFETY: `self.dpy` is an active X11 Display connection.
        unsafe { (self.api.default_root_window)(self.dpy) }
    }

    pub(crate) fn atom(&mut self, name: &'static str) -> c_ulong {
        if let Some(&cached) = self.atoms.get(name) {
            return cached;
        }
        let Ok(cstr) = CString::new(name) else {
            return NONE;
        };
        // SAFETY: `self.dpy` is valid and `cstr` is NUL-terminated.
        let id = unsafe { (self.api.intern_atom)(self.dpy, cstr.as_ptr(), 0) };
        if id != NONE {
            self.atoms.insert(name, id);
        }
        id
    }

    pub(crate) fn read_u64_prop(&self, win: c_ulong, prop: c_ulong, req_type: c_ulong) -> Vec<u64> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Queries format-32 X11 property items and frees the Xlib buffer immediately.
        let status = unsafe {
            (self.api.get_window_property)(
                self.dpy,
                win,
                prop,
                0,
                4096,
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
            return Vec::new();
        }
        let mut out = Vec::new();
        if actual_format == 32 && nitems > 0 {
            let count = ulong_to_usize(nitems);
            out.reserve(count);
            let step = std::mem::size_of::<c_ulong>();
            for i in 0..count {
                // SAFETY: Format-32 values are stored as packed `c_ulong` words by Xlib.
                let val = unsafe { std::ptr::read_unaligned(data.add(i * step).cast::<c_ulong>()) };
                out.push(ulong_to_u64(val));
            }
        }
        // SAFETY: Releases the property buffer allocated by `XGetWindowProperty`.
        unsafe {
            let _ = (self.api.free)(data.cast());
        }
        out
    }

    pub(crate) fn read_bytes_prop(&self, win: c_ulong, prop: c_ulong) -> Vec<u8> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Queries format-8 X11 property bytes and frees the Xlib buffer immediately.
        let status = unsafe {
            (self.api.get_window_property)(
                self.dpy,
                win,
                prop,
                0,
                1024,
                0,
                ANY_PROPERTY_TYPE,
                &mut actual_type,
                &mut actual_format,
                &mut nitems,
                &mut bytes_after,
                &mut data,
            )
        };
        if status != 0 || data.is_null() {
            return Vec::new();
        }
        let out = if actual_format == 8 && nitems > 0 {
            // SAFETY: `actual_format == 8` guarantees `nitems` readable bytes.
            unsafe { std::slice::from_raw_parts(data, ulong_to_usize(nitems)) }.to_vec()
        } else {
            Vec::new()
        };
        // SAFETY: Releases the property buffer allocated by `XGetWindowProperty`.
        unsafe {
            let _ = (self.api.free)(data.cast());
        }
        out
    }

    pub(crate) fn active_window(&mut self) -> Option<c_ulong> {
        let atom = self.atom("_NET_ACTIVE_WINDOW");
        let vals = self.read_u64_prop(self.root(), atom, XA_WINDOW);
        if let Some(&w) = vals.first()
            && w != 0
        {
            return Some(u64_to_ulong(w));
        }
        let mut focus_win: c_ulong = 0;
        let mut revert: c_int = 0;
        // SAFETY: Queries X11 input focus window when `_NET_ACTIVE_WINDOW` is absent.
        unsafe {
            let _ = (self.api.get_input_focus)(self.dpy, &mut focus_win, &mut revert);
        }
        if focus_win > 1 { Some(focus_win) } else { None }
    }

    pub(crate) fn window_pid(&mut self, win: c_ulong) -> Option<u32> {
        let atom = self.atom("_NET_WM_PID");
        self.read_u64_prop(win, atom, XA_CARDINAL)
            .first()
            .and_then(|&v| u32::try_from(v).ok())
            .filter(|&pid| pid > 0)
    }

    pub(crate) fn read_window_title(&mut self, win: c_ulong) -> Option<String> {
        let net_wm_name = self.atom("_NET_WM_NAME");
        let bytes = self.read_bytes_prop(win, net_wm_name);
        if !bytes.is_empty() {
            let text = String::from_utf8_lossy(&bytes);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        let wm_name = self.atom("WM_NAME");
        let fallback = self.read_bytes_prop(win, wm_name);
        if !fallback.is_empty() {
            let text = String::from_utf8_lossy(&fallback);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
        None
    }

    pub(crate) fn window_has_net_wm_state(
        &mut self,
        win: c_ulong,
        state_name: &'static str,
    ) -> bool {
        let wm_state = self.atom("_NET_WM_STATE");
        let target_atom = self.atom(state_name);
        if wm_state == NONE || target_atom == NONE {
            return false;
        }
        let target_u64 = ulong_to_u64(target_atom);
        self.read_u64_prop(win, wm_state, XA_ATOM)
            .into_iter()
            .any(|atom| atom == target_u64)
    }

    pub(crate) fn window_rect(&self, win: c_ulong) -> Option<ScreenRect> {
        let mut geom_root: c_ulong = 0;
        let mut x: c_int = 0;
        let mut y: c_int = 0;
        let mut w: c_uint = 0;
        let mut h: c_uint = 0;
        let mut border: c_uint = 0;
        let mut depth: c_uint = 0;
        // SAFETY: Queries window width and height on `self.dpy`.
        let ok = unsafe {
            (self.api.get_geometry)(
                self.dpy,
                win,
                &mut geom_root,
                &mut x,
                &mut y,
                &mut w,
                &mut h,
                &mut border,
                &mut depth,
            )
        };
        if ok == 0 || w == 0 || h == 0 {
            return None;
        }
        let mut root_x: c_int = 0;
        let mut root_y: c_int = 0;
        let mut child: c_ulong = 0;
        // SAFETY: Translates `(0, 0)` of `win` into root-window screen coordinates.
        let tr = unsafe {
            (self.api.translate_coordinates)(
                self.dpy,
                win,
                self.root(),
                0,
                0,
                &mut root_x,
                &mut root_y,
                &mut child,
            )
        };
        if tr == 0 {
            return None;
        }
        Some((
            root_x,
            root_y,
            root_x.saturating_add(w as i32),
            root_y.saturating_add(h as i32),
        ))
    }

    pub(crate) fn query_pointer_root(&self) -> Option<(i32, i32)> {
        let mut qr_root: c_ulong = 0;
        let mut qr_child: c_ulong = 0;
        let mut rx: c_int = 0;
        let mut ry: c_int = 0;
        let mut wx: c_int = 0;
        let mut wy: c_int = 0;
        let mut mask: c_uint = 0;
        // SAFETY: Queries global pointer coordinates on the root window.
        let ok = unsafe {
            (self.api.query_pointer)(
                self.dpy,
                self.root(),
                &mut qr_root,
                &mut qr_child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            )
        };
        if ok != 0 { Some((rx, ry)) } else { None }
    }

    fn send_root_client_msg(&self, target_win: c_ulong, msg_type: c_ulong, data: [c_long; 5]) {
        let mut ev = XEvent {
            client: XClientMessageEvent {
                event_type: CLIENT_MESSAGE,
                _serial: 0,
                _send_event: 1,
                _display: self.dpy,
                _window: target_win,
                message_type: msg_type,
                _format: 32,
                data: XClientMessageData { l: data },
            },
        };
        // SAFETY: Dispatches a 32-bit EWMH `ClientMessage` to the root window.
        unsafe {
            let _ = (self.api.send_event)(
                self.dpy,
                self.root(),
                0,
                SUBSTRUCTURE_REDIRECT_MASK | SUBSTRUCTURE_NOTIFY_MASK,
                &mut ev,
            );
            let _ = (self.api.flush)(self.dpy);
        }
    }

    pub(crate) fn set_window_above(&mut self, win: c_ulong, above: bool) {
        let wm_state = self.atom("_NET_WM_STATE");
        let state_above = self.atom("_NET_WM_STATE_ABOVE");
        let action: c_long = if above { 1 } else { 0 };
        self.send_root_client_msg(
            win,
            wm_state,
            [action, ulong_to_clong(state_above), 0, 1, 0],
        );
    }

    pub(crate) fn set_window_skip_taskbar_and_pager(&mut self, win: c_ulong) {
        let wm_state = self.atom("_NET_WM_STATE");
        let skip_taskbar = self.atom("_NET_WM_STATE_SKIP_TASKBAR");
        let skip_pager = self.atom("_NET_WM_STATE_SKIP_PAGER");
        self.send_root_client_msg(
            win,
            wm_state,
            [
                1,
                ulong_to_clong(skip_taskbar),
                ulong_to_clong(skip_pager),
                1,
                0,
            ],
        );
    }

    pub(crate) fn activate_window(&mut self, win: c_ulong) {
        let active_atom = self.atom("_NET_ACTIVE_WINDOW");
        self.send_root_client_msg(win, active_atom, [1, ulong_to_clong(CURRENT_TIME), 0, 0, 0]);
        // SAFETY: Maps, raises, and requests X11 keyboard input focus for `win`.
        unsafe {
            let _ = (self.api.map_raised)(self.dpy, win);
            let _ = (self.api.raise_window)(self.dpy, win);
            let _ = (self.api.set_input_focus)(self.dpy, win, REVERT_TO_POINTER_ROOT, CURRENT_TIME);
            let _ = (self.api.flush)(self.dpy);
        }
    }

    pub(crate) fn move_resize_window(&self, win: c_ulong, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: Atomically updates `win` position and non-zero size on `self.dpy`.
        unsafe {
            let _ = (self.api.move_resize_window)(
                self.dpy,
                win,
                x,
                y,
                w.max(24) as c_uint,
                h.max(24) as c_uint,
            );
            let _ = (self.api.flush)(self.dpy);
        }
    }

    pub(crate) fn map_raised(&self, win: c_ulong) {
        // SAFETY: Maps and raises `win` on `self.dpy`.
        unsafe {
            let _ = (self.api.map_raised)(self.dpy, win);
            let _ = (self.api.flush)(self.dpy);
        }
    }

    pub(crate) fn unmap_window(&self, win: c_ulong) {
        // SAFETY: Unmaps `win` while preserving its backing surface.
        unsafe {
            let _ = (self.api.unmap_window)(self.dpy, win);
            let _ = (self.api.flush)(self.dpy);
        }
    }

    pub(crate) fn query_xrandr_monitors(&self) -> Option<Vec<ScreenRect>> {
        let (get_mons, free_mons) = (self.api.xrr_get_monitors?, self.api.xrr_free_monitors?);
        let mut nmon: c_int = 0;
        // SAFETY: Enumerates active XRandR monitors and frees the buffer immediately.
        let ptr = unsafe { get_mons(self.dpy, self.root(), 1, &mut nmon) };
        if ptr.is_null() || nmon <= 0 {
            if !ptr.is_null() {
                // SAFETY: Frees non-null buffer returned by `XRRGetMonitors`.
                unsafe {
                    free_mons(ptr);
                }
            }
            return None;
        }
        // SAFETY: `ptr` holds `nmon` initialized `XrrMonitorInfo` items.
        let slice = unsafe { std::slice::from_raw_parts(ptr, nmon as usize) };
        let mut rects = Vec::with_capacity(slice.len());
        for mon in slice {
            if mon.width > 0 && mon.height > 0 {
                rects.push((
                    mon.x,
                    mon.y,
                    mon.x.saturating_add(mon.width),
                    mon.y.saturating_add(mon.height),
                ));
            }
        }
        // SAFETY: Balances `XRRGetMonitors` with `XRRFreeMonitors`.
        unsafe {
            free_mons(ptr);
        }
        if rects.is_empty() { None } else { Some(rects) }
    }

    pub(crate) fn default_screen_dimensions(&self) -> Option<(i32, i32)> {
        // SAFETY: Queries default X11 screen pixel dimensions.
        let (w, h) = unsafe {
            let scr = (self.api.default_screen)(self.dpy);
            (
                (self.api.display_width)(self.dpy, scr),
                (self.api.display_height)(self.dpy, scr),
            )
        };
        if w > 0 && h > 0 { Some((w, h)) } else { None }
    }
}
