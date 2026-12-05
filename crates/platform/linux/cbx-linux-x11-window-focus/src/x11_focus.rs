//! Minimal `dlopen("libX11.so.6")` + optional `libXrandr.so.2` focus arbitration,
//! `_NET_ACTIVE_WINDOW` / `XSetInputFocus` capture and restore, and auxiliary popup role hosts.

use std::collections::{BTreeSet, HashMap};
use std::ffi::{CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

use cbx_model::{
    ForegroundWindowToken, NativeWindowHandle, PhysicalPoint, PhysicalRect, PlatformError,
};
use cbx_plat_window_focus::{ActiveWindowInfo, HoverPopupPlacement, WindowRole};

use crate::roles::{
    X11WindowRoleRegistry, compute_hover_popup_layout, compute_transient_popup_origin,
    parse_wm_class_bytes, point_in_rect,
};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const NONE: c_ulong = 0;
const CURRENT_TIME: c_ulong = 0;
const ANY_PROPERTY_TYPE: c_ulong = 0;
const XA_CARDINAL: c_ulong = 6;
const XA_WINDOW: c_ulong = 33;
const REVERT_TO_POINTER_ROOT: c_int = 1;
const CLIENT_MESSAGE: c_int = 33;
const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;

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
    fn to_usize(self) -> usize;
    fn from_usize(v: usize) -> Self;
}

impl ULongExt for u64 {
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

impl ULongExt for u32 {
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

trait LongExt: Copy {
    fn from_i64(v: i64) -> Self;
}

impl LongExt for i64 {
    fn from_i64(v: i64) -> Self {
        v
    }
}

impl LongExt for i32 {
    fn from_i64(v: i64) -> Self {
        v as i32
    }
}

fn ulong_to_clong(v: c_ulong) -> c_long {
    LongExt::from_i64(ULongExt::to_u64(v) as i64)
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

struct X11FocusApi {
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
    xrr_get_monitors: Option<
        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, *mut c_int) -> *mut XrrMonitorInfo,
    >,
    xrr_free_monitors: Option<unsafe extern "C" fn(*mut XrrMonitorInfo)>,
}

// SAFETY: Resolved dynamic library symbols stay valid and immutable for process lifetime.
unsafe impl Send for X11FocusApi {}
// SAFETY: Shared Display access is strictly serialized behind `FOCUS_CONN`.
unsafe impl Sync for X11FocusApi {}

struct FocusConn {
    api: &'static X11FocusApi,
    dpy: *mut c_void,
    atoms: HashMap<&'static str, c_ulong>,
}

// SAFETY: Exclusively owned inside `FOCUS_CONN: Mutex<Option<FocusConn>>`.
unsafe impl Send for FocusConn {}

impl Drop for FocusConn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: Closes X11 Display opened in `with_conn`.
            unsafe {
                let _ = (self.api.close_display)(self.dpy);
            }
            self.dpy = null_mut();
        }
    }
}

static FOCUS_API: OnceLock<Option<X11FocusApi>> = OnceLock::new();
static FOCUS_CONN: Mutex<Option<FocusConn>> = Mutex::new(None);
static WINDOW_ROLES: X11WindowRoleRegistry = X11WindowRoleRegistry::new();
static HOVER_CARD_RECT: Mutex<Option<PhysicalRect>> = Mutex::new(None);

fn load_api() -> Option<&'static X11FocusApi> {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return None;
    }
    FOCUS_API
        .get_or_init(|| {
            // SAFETY: Dynamically loads minimal X11 focus & popup symbols from `libX11.so.6`
            // and optional `libXrandr.so.2`, installing a non-fatal error handler.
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
                            Some(std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn(
                                    *mut c_void,
                                    c_ulong,
                                    c_int,
                                    *mut c_int,
                                )
                                    -> *mut XrrMonitorInfo,
                            >(g)),
                            Some(std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn(*mut XrrMonitorInfo),
                            >(f)),
                        )
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let api = X11FocusApi {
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
                static INSTALL_ERR: Once = Once::new();
                INSTALL_ERR.call_once(|| {
                    let _ = (api.set_error_handler)(Some(x11_ignore_error));
                });
                Some(api)
            }
        })
        .as_ref()
}

fn with_conn<R>(f: impl FnOnce(&mut FocusConn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = FOCUS_CONN.lock().ok()?;
    if guard.is_none() {
        // SAFETY: Opens one persistent X11 Display serialized by `FOCUS_CONN`.
        let dpy = unsafe { (api.open_display)(null()) };
        if dpy.is_null() {
            return None;
        }
        *guard = Some(FocusConn {
            api,
            dpy,
            atoms: HashMap::with_capacity(16),
        });
    }
    guard.as_mut().map(f)
}

fn read_proc_comm(pid: u32) -> Option<String> {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

impl FocusConn {
    fn root(&self) -> c_ulong {
        // SAFETY: `self.dpy` is valid.
        unsafe { (self.api.default_root_window)(self.dpy) }
    }

    fn atom(&mut self, name: &'static str) -> c_ulong {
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

    fn read_u64_prop(&self, win: c_ulong, prop: c_ulong, req_type: c_ulong) -> Vec<u64> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Queries 32-bit property array on `win` and immediately frees Xlib buffer.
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
            let count = ULongExt::to_usize(nitems);
            out.reserve(count);
            let step = std::mem::size_of::<c_ulong>();
            for i in 0..count {
                // SAFETY: Format-32 property array holds `count` `c_ulong` elements.
                let val = unsafe { std::ptr::read_unaligned(data.add(i * step).cast::<c_ulong>()) };
                out.push(ULongExt::to_u64(val));
            }
        }
        // SAFETY: Frees Xlib buffer.
        unsafe {
            let _ = (self.api.free)(data.cast());
        }
        out
    }

    fn read_bytes_prop(&self, win: c_ulong, prop: c_ulong) -> Vec<u8> {
        let mut actual_type: c_ulong = 0;
        let mut actual_format: c_int = 0;
        let mut nitems: c_ulong = 0;
        let mut bytes_after: c_ulong = 0;
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Queries 8-bit property bytes on `win` and immediately frees Xlib buffer.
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
            // SAFETY: `actual_format == 8` yields `nitems` readable bytes.
            unsafe { std::slice::from_raw_parts(data, ULongExt::to_usize(nitems)) }.to_vec()
        } else {
            Vec::new()
        };
        // SAFETY: Frees Xlib buffer.
        unsafe {
            let _ = (self.api.free)(data.cast());
        }
        out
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
        // SAFETY: Sends a standard EWMH `ClientMessage` to the root window.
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

    fn active_window(&mut self) -> Option<c_ulong> {
        let atom = self.atom("_NET_ACTIVE_WINDOW");
        if let Some(&w) = self.read_u64_prop(self.root(), atom, XA_WINDOW).first()
            && w != 0
        {
            return Some(ULongExt::from_u64(w));
        }
        let mut focus_win: c_ulong = 0;
        let mut revert: c_int = 0;
        // SAFETY: Fallback when WM does not publish `_NET_ACTIVE_WINDOW`.
        unsafe {
            let _ = (self.api.get_input_focus)(self.dpy, &mut focus_win, &mut revert);
        }
        (focus_win > 1).then_some(focus_win)
    }

    fn window_pid(&mut self, win: c_ulong) -> Option<u32> {
        let atom = self.atom("_NET_WM_PID");
        self.read_u64_prop(win, atom, XA_CARDINAL)
            .first()
            .and_then(|&v| u32::try_from(v).ok())
            .filter(|&pid| pid > 0)
    }

    fn read_window_title(&mut self, win: c_ulong) -> Option<String> {
        for name in ["_NET_WM_NAME", "WM_NAME"] {
            let atom = self.atom(name);
            let bytes = self.read_bytes_prop(win, atom);
            if !bytes.is_empty() {
                let text = String::from_utf8_lossy(&bytes);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
        None
    }

    fn window_rect(&self, win: c_ulong) -> Option<PhysicalRect> {
        let mut geom_root: c_ulong = 0;
        let mut x: c_int = 0;
        let mut y: c_int = 0;
        let mut w: c_uint = 0;
        let mut h: c_uint = 0;
        let mut border: c_uint = 0;
        let mut depth: c_uint = 0;
        // SAFETY: Queries geometry of `win`.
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
        // SAFETY: Translates `(0, 0)` of `win` to root coordinates.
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
        (tr != 0).then_some(PhysicalRect::new(root_x, root_y, w as i32, h as i32))
    }

    fn query_pointer_root(&self) -> Option<PhysicalPoint> {
        let mut qr_root: c_ulong = 0;
        let mut qr_child: c_ulong = 0;
        let mut rx: c_int = 0;
        let mut ry: c_int = 0;
        let mut wx: c_int = 0;
        let mut wy: c_int = 0;
        let mut mask: c_uint = 0;
        // SAFETY: Read-only root pointer query.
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
        (ok != 0).then_some(PhysicalPoint { x: rx, y: ry })
    }

    fn set_window_above(&mut self, win: c_ulong, above: bool) {
        let wm_state = self.atom("_NET_WM_STATE");
        let state_above = self.atom("_NET_WM_STATE_ABOVE");
        let action: c_long = if above { 1 } else { 0 };
        self.send_root_client_msg(
            win,
            wm_state,
            [action, ulong_to_clong(state_above), 0, 1, 0],
        );
    }

    fn set_window_skip_taskbar_and_pager(&mut self, win: c_ulong) {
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

    fn activate_window(&mut self, win: c_ulong) {
        let active_atom = self.atom("_NET_ACTIVE_WINDOW");
        self.send_root_client_msg(win, active_atom, [1, ulong_to_clong(CURRENT_TIME), 0, 0, 0]);
        // SAFETY: Maps, raises, and requests X11 input focus for `win`.
        unsafe {
            let _ = (self.api.map_raised)(self.dpy, win);
            let _ = (self.api.raise_window)(self.dpy, win);
            let _ = (self.api.set_input_focus)(self.dpy, win, REVERT_TO_POINTER_ROOT, CURRENT_TIME);
            let _ = (self.api.flush)(self.dpy);
        }
    }

    fn move_resize_window(&self, win: c_ulong, x: i32, y: i32, w: i32, h: i32) {
        // SAFETY: Updates window bounds on the open X11 Display.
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

    fn map_raised(&self, win: c_ulong) {
        // SAFETY: Maps and raises `win`.
        unsafe {
            let _ = (self.api.map_raised)(self.dpy, win);
            let _ = (self.api.flush)(self.dpy);
        }
    }

    fn unmap_window(&self, win: c_ulong) {
        // SAFETY: Unmaps `win` while preserving its surface.
        unsafe {
            let _ = (self.api.unmap_window)(self.dpy, win);
            let _ = (self.api.flush)(self.dpy);
        }
    }

    fn find_own_window_for_role(&mut self, role: WindowRole) -> Option<c_ulong> {
        let self_pid = std::process::id();
        if let Some(active) = self.active_window()
            && self.window_pid(active) == Some(self_pid)
            && !WINDOW_ROLES.is_reserved_for_other_role(ULongExt::to_usize(active), role)
        {
            return Some(active);
        }
        let client_list = self.atom("_NET_CLIENT_LIST");
        let clients = self.read_u64_prop(self.root(), client_list, XA_WINDOW);
        for &raw in clients.iter().rev() {
            let win = ULongExt::from_u64(raw);
            if win != 0
                && self.window_pid(win) == Some(self_pid)
                && !WINDOW_ROLES.is_reserved_for_other_role(ULongExt::to_usize(win), role)
            {
                return Some(win);
            }
        }
        None
    }

    fn resolve_role(&mut self, role: WindowRole) -> Option<c_ulong> {
        let cached = WINDOW_ROLES.get(role);
        if cached != 0 {
            let win = ULongExt::from_usize(cached);
            if self.window_rect(win).is_some() {
                return Some(win);
            }
        }
        if role == WindowRole::MainPanel
            && let Some(found) = self.find_own_window_for_role(role)
        {
            WINDOW_ROLES.register(role, ULongExt::to_usize(found));
            return Some(found);
        }
        None
    }

    fn work_area_for_point(&mut self, pt: PhysicalPoint) -> PhysicalRect {
        let mut areas = Vec::new();
        let net_workarea = self.atom("_NET_WORKAREA");
        let raw_wa = self.read_u64_prop(self.root(), net_workarea, XA_CARDINAL);
        let global_wa = raw_wa
            .as_chunks::<4>()
            .0
            .first()
            .and_then(|&[rx, ry, rw, rh]| {
                let x = i32::try_from(rx).ok()?;
                let y = i32::try_from(ry).ok()?;
                let w = i32::try_from(rw).ok()?;
                let h = i32::try_from(rh).ok()?;
                (w > 0 && h > 0).then_some(PhysicalRect::new(x, y, w, h))
            });

        if let (Some(get_mons), Some(free_mons)) =
            (self.api.xrr_get_monitors, self.api.xrr_free_monitors)
        {
            let mut nmon: c_int = 0;
            // SAFETY: Enumerates active XRandR monitors and frees buffer immediately.
            let ptr = unsafe { get_mons(self.dpy, self.root(), 1, &mut nmon) };
            if !ptr.is_null() && nmon > 0 {
                // SAFETY: `ptr` holds `nmon` initialized `XrrMonitorInfo` entries.
                let slice = unsafe { std::slice::from_raw_parts(ptr, nmon as usize) };
                for m in slice {
                    if m.width > 0 && m.height > 0 {
                        let mon = PhysicalRect::new(m.x, m.y, m.width, m.height);
                        if let Some(wa) = global_wa {
                            let l = mon.x.max(wa.x);
                            let t = mon.y.max(wa.y);
                            let r = (mon.x + mon.width).min(wa.x + wa.width);
                            let b = (mon.y + mon.height).min(wa.y + wa.height);
                            if r > l && b > t {
                                areas.push(PhysicalRect::new(l, t, r - l, b - t));
                                continue;
                            }
                        }
                        areas.push(mon);
                    }
                }
                // SAFETY: Frees XRandR monitor array.
                unsafe {
                    free_mons(ptr);
                }
            } else if !ptr.is_null() {
                // SAFETY: Frees non-null buffer returned by `XRRGetMonitors`.
                unsafe {
                    free_mons(ptr);
                }
            }
        }
        if areas.is_empty()
            && let Some(wa) = global_wa
        {
            areas.push(wa);
        }
        if areas.is_empty() {
            // SAFETY: Queries default screen dimensions as fallback.
            let (w, h) = unsafe {
                let scr = (self.api.default_screen)(self.dpy);
                (
                    (self.api.display_width)(self.dpy, scr),
                    (self.api.display_height)(self.dpy, scr),
                )
            };
            if w > 0 && h > 0 {
                areas.push(PhysicalRect::new(0, 0, w, h));
            }
        }

        if let Some(&hit) = areas.iter().find(|r| point_in_rect(**r, pt.x, pt.y)) {
            return hit;
        }
        areas
            .into_iter()
            .min_by_key(|r| {
                let cx = pt.x.clamp(r.x, r.x.saturating_add(r.width).max(r.x));
                let cy = pt.y.clamp(r.y, r.y.saturating_add(r.height).max(r.y));
                i64::from((pt.x - cx).abs()) + i64::from((pt.y - cy).abs())
            })
            .unwrap_or(PhysicalRect::new(0, 0, 1920, 1080))
    }
}

pub fn query_active_window_info() -> ActiveWindowInfo {
    with_conn(|conn| {
        let Some(win) = conn.active_window() else {
            return ActiveWindowInfo::default();
        };
        let wm_class_atom = conn.atom("WM_CLASS");
        let (instance, class_name) =
            parse_wm_class_bytes(&conn.read_bytes_prop(win, wm_class_atom));
        let process_id = conn.window_pid(win);
        let proc_name = process_id.and_then(read_proc_comm);
        let app_name = class_name.or(proc_name).or(instance);
        let window_title = conn.read_window_title(win);
        ActiveWindowInfo {
            app_name,
            window_title,
            process_id,
        }
    })
    .unwrap_or_default()
}

pub fn capture_foreground_window() -> Option<ForegroundWindowToken> {
    with_conn(|conn| {
        let win = conn.active_window()?;
        if conn.window_pid(win) == Some(std::process::id()) {
            return None;
        }
        Some(ForegroundWindowToken(ULongExt::to_usize(win) as isize))
    })
    .flatten()
}

pub fn restore_foreground_window(token: ForegroundWindowToken) -> Result<(), PlatformError> {
    let raw = token.0 as usize;
    if raw == 0 {
        return Ok(());
    }
    let win = ULongExt::from_usize(raw);
    let restored = with_conn(|conn| {
        conn.activate_window(win);
    })
    .is_some();
    if restored {
        Ok(())
    } else {
        Err(PlatformError::Unsupported(
            "X11 display unavailable for focus restoration".to_owned(),
        ))
    }
}

pub fn is_foreground_window(token: ForegroundWindowToken) -> bool {
    let raw = token.0 as usize;
    if raw == 0 {
        return false;
    }
    let target = ULongExt::from_usize(raw);
    with_conn(|conn| conn.active_window() == Some(target)).unwrap_or(false)
}

pub fn is_own_process_foreground() -> bool {
    with_conn(|conn| {
        let Some(active) = conn.active_window() else {
            return false;
        };
        conn.window_pid(active) == Some(std::process::id())
    })
    .unwrap_or(false)
}

pub fn list_running_desktop_apps() -> Vec<String> {
    with_conn(|conn| {
        let self_pid = std::process::id();
        let client_list_atom = conn.atom("_NET_CLIENT_LIST");
        let wm_class_atom = conn.atom("WM_CLASS");
        let clients = conn.read_u64_prop(conn.root(), client_list_atom, XA_WINDOW);
        let mut names = BTreeSet::new();
        for raw in clients {
            let win = ULongExt::from_u64(raw);
            if win == 0 || conn.window_pid(win) == Some(self_pid) {
                continue;
            }
            let (instance, class_name) =
                parse_wm_class_bytes(&conn.read_bytes_prop(win, wm_class_atom));
            let label = class_name
                .or_else(|| conn.window_pid(win).and_then(read_proc_comm))
                .or(instance);
            if let Some(name) = label
                && !name.eq_ignore_ascii_case("clipboardx")
                && !name.eq_ignore_ascii_case("clipboardx-app")
            {
                names.insert(name);
            }
        }
        names.into_iter().collect()
    })
    .unwrap_or_default()
}

pub fn bring_main_to_front(keep_topmost: bool) {
    let _ = with_conn(|conn| {
        if let Some(win) = conn.resolve_role(WindowRole::MainPanel) {
            conn.set_window_above(win, keep_topmost);
            conn.activate_window(win);
        }
    });
}

pub fn register_window_role(role: WindowRole) -> Option<NativeWindowHandle> {
    with_conn(|conn| {
        let win = conn.find_own_window_for_role(role)?;
        let raw = ULongExt::to_usize(win);
        if role == WindowRole::PinSticker {
            WINDOW_ROLES.register_with_liveness(role, raw, |h| {
                conn.window_rect(ULongExt::from_usize(h)).is_some()
            });
        } else {
            WINDOW_ROLES.register(role, raw);
        }
        if role != WindowRole::MainPanel {
            conn.set_window_skip_taskbar_and_pager(win);
        }
        NativeWindowHandle::new(raw)
    })
    .flatten()
}

pub fn reset_window_role(role: WindowRole) {
    WINDOW_ROLES.unregister(role);
    if role == WindowRole::HoverPreview
        && let Ok(mut guard) = HOVER_CARD_RECT.lock()
    {
        *guard = None;
    }
}

pub fn configure_tray_popup(
    anchor: PhysicalPoint,
    visual_w: i32,
    visual_h: i32,
    shadow_margin: i32,
) {
    let _ = with_conn(|conn| {
        let Some(win) = conn.resolve_role(WindowRole::TrayMenu) else {
            return;
        };
        let work = conn.work_area_for_point(anchor);
        let origin =
            compute_transient_popup_origin(anchor, visual_w, visual_h, work, shadow_margin.max(8));
        conn.set_window_above(win, true);
        conn.set_window_skip_taskbar_and_pager(win);
        conn.move_resize_window(win, origin.x, origin.y, visual_w, visual_h);
        conn.map_raised(win);
        conn.activate_window(win);
    });
}

pub fn configure_pin_sticker() {
    let _ = with_conn(|conn| {
        if let Some(win) = conn.find_own_window_for_role(WindowRole::PinSticker) {
            WINDOW_ROLES.register_with_liveness(
                WindowRole::PinSticker,
                ULongExt::to_usize(win),
                |h| conn.window_rect(ULongExt::from_usize(h)).is_some(),
            );
            conn.set_window_above(win, true);
            conn.set_window_skip_taskbar_and_pager(win);
        }
    });
}

pub fn position_hover_popup(placement: HoverPopupPlacement) -> bool {
    with_conn(|conn| {
        let center = PhysicalPoint {
            x: placement.main_rect.x + placement.main_rect.width / 2,
            y: placement.main_rect.y + placement.main_rect.height / 2,
        };
        let work = conn.work_area_for_point(center);
        let (origin, on_left, card_rect) = compute_hover_popup_layout(placement, work);
        if let Ok(mut guard) = HOVER_CARD_RECT.lock() {
            *guard = Some(card_rect);
        }
        if let Some(win) = conn.resolve_role(WindowRole::HoverPreview) {
            let shadow2 = placement.shadow_margin.max(0).saturating_mul(2);
            conn.set_window_above(win, true);
            conn.set_window_skip_taskbar_and_pager(win);
            conn.move_resize_window(
                win,
                origin.x,
                origin.y,
                placement.popup_width.saturating_add(shadow2),
                placement.popup_height.saturating_add(shadow2),
            );
            conn.map_raised(win);
        }
        on_left
    })
    .unwrap_or(true)
}

pub fn hide_hover_popup() {
    restore_main_focus_from_hover();
    if let Ok(mut guard) = HOVER_CARD_RECT.lock() {
        *guard = None;
    }
    let _ = with_conn(|conn| {
        if let Some(win) = conn.resolve_role(WindowRole::HoverPreview) {
            conn.unmap_window(win);
        }
    });
}

pub fn activate_hover_popup() {
    let _ = with_conn(|conn| {
        let Some(active) = conn.active_window() else {
            return;
        };
        if conn.window_pid(active) != Some(std::process::id()) {
            return;
        }
        if let Some(win) = conn.resolve_role(WindowRole::HoverPreview) {
            conn.activate_window(win);
        }
    });
}

pub fn restore_main_focus_from_hover() {
    let preview = WINDOW_ROLES.get(WindowRole::HoverPreview);
    if preview == 0 {
        return;
    }
    let preview_win = ULongExt::from_usize(preview);
    let _ = with_conn(|conn| {
        if conn.active_window() == Some(preview_win)
            && let Some(main) = conn.resolve_role(WindowRole::MainPanel)
        {
            conn.activate_window(main);
        }
    });
}

pub fn is_cursor_over_role(role: WindowRole) -> Option<bool> {
    let cached_hover = if role == WindowRole::HoverPreview {
        HOVER_CARD_RECT.lock().ok().and_then(|g| *g)
    } else {
        None
    };
    with_conn(|conn| {
        let pt = conn.query_pointer_root()?;
        if let Some(rect) = cached_hover {
            return Some(point_in_rect(rect, pt.x, pt.y));
        }
        let win = conn.resolve_role(role)?;
        let rect = conn.window_rect(win)?;
        Some(point_in_rect(rect, pt.x, pt.y))
    })
    .flatten()
}
