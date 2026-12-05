//! Minimal `dlopen("libX11.so.6")` + optional `libXrandr.so.2` window-frame operations:
//! borderless Motif hints, EWMH `_NET_WM_STATE_ABOVE` / `_NET_WM_STATE_SKIP_TASKBAR` /
//! `_NET_WM_STATE_SKIP_PAGER`, `_NET_WM_MOVERESIZE`, `WM_NORMAL_HINTS` resize bounds,
//! and work-area-clamped geometry updates.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

use cbx_model::{NativeWindowHandle, PhysicalPoint, PhysicalRect};
use cbx_plat_window_frame::{WindowResizeBounds, WindowResizeEdge, clamp_rect_to_work_area};

use crate::{
    intersect_monitor_with_workarea, parse_net_workarea_quads, select_work_area_for_point,
    x11_moveresize_direction,
};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const NONE: c_ulong = 0;
const PROP_MODE_REPLACE: c_int = 0;
const XA_CARDINAL: c_ulong = 6;
const XA_WINDOW: c_ulong = 33;
const XA_WM_SIZE_HINTS: c_ulong = 41;
const CLIENT_MESSAGE: c_int = 33;
const SUBSTRUCTURE_NOTIFY_MASK: c_long = 1 << 19;
const SUBSTRUCTURE_REDIRECT_MASK: c_long = 1 << 20;
const NET_WM_MOVERESIZE_MOVE: c_long = 8;
const P_MIN_SIZE: c_long = 1 << 4;
const P_MAX_SIZE: c_long = 1 << 5;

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
    fn from_cint(v: c_int) -> Self;
}

impl LongExt for i64 {
    fn from_i64(v: i64) -> Self {
        v
    }
    fn from_cint(v: c_int) -> Self {
        i64::from(v)
    }
}

impl LongExt for i32 {
    fn from_i64(v: i64) -> Self {
        v as i32
    }
    fn from_cint(v: c_int) -> Self {
        v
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

struct X11FrameApi {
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
    move_window: unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_int) -> c_int,
    move_resize_window:
        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_int, c_uint, c_uint) -> c_int,
    get_input_focus: unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int,
    send_event: unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_long, *mut XEvent) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    xrr_get_monitors: Option<
        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, *mut c_int) -> *mut XrrMonitorInfo,
    >,
    xrr_free_monitors: Option<unsafe extern "C" fn(*mut XrrMonitorInfo)>,
}

// SAFETY: Dynamic library symbols remain immutable and valid for process lifetime.
unsafe impl Send for X11FrameApi {}
// SAFETY: Shared Display access is strictly serialized behind `FRAME_CONN`.
unsafe impl Sync for X11FrameApi {}

struct FrameConn {
    api: &'static X11FrameApi,
    dpy: *mut c_void,
    atoms: HashMap<&'static str, c_ulong>,
}

// SAFETY: Exclusively owned inside `FRAME_CONN: Mutex<Option<FrameConn>>`.
unsafe impl Send for FrameConn {}

impl Drop for FrameConn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: Closes the X11 Display opened in `with_conn`.
            unsafe {
                let _ = (self.api.close_display)(self.dpy);
            }
            self.dpy = null_mut();
        }
    }
}

static FRAME_API: OnceLock<Option<X11FrameApi>> = OnceLock::new();
static FRAME_CONN: Mutex<Option<FrameConn>> = Mutex::new(None);

fn load_api() -> Option<&'static X11FrameApi> {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return None;
    }
    FRAME_API
        .get_or_init(|| {
            // SAFETY: Dynamically loads minimal EWMH window-frame symbols from `libX11.so.6`
            // and optional `libXrandr.so.2`, installing a non-fatal X11 error handler.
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

                let api = X11FrameApi {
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
                    move_window: sym!(
                        c"XMoveWindow",
                        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_int) -> c_int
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
                    sync: sym!(c"XSync", unsafe extern "C" fn(*mut c_void, c_int) -> c_int),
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

fn with_conn<R>(f: impl FnOnce(&mut FrameConn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = FRAME_CONN.lock().ok()?;
    if guard.is_none() {
        // SAFETY: Opens one persistent X11 connection serialized by `FRAME_CONN`.
        let dpy = unsafe { (api.open_display)(null()) };
        if dpy.is_null() {
            return None;
        }
        *guard = Some(FrameConn {
            api,
            dpy,
            atoms: HashMap::with_capacity(12),
        });
    }
    guard.as_mut().map(f)
}

impl FrameConn {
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
        // SAFETY: Frees Xlib-allocated buffer.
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
        // SAFETY: Sends a standard 32-bit EWMH `ClientMessage` to the root window.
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

    fn find_own_window(&mut self) -> Option<c_ulong> {
        let self_pid = std::process::id();
        if let Some(active) = self.active_window()
            && self.window_pid(active) == Some(self_pid)
        {
            return Some(active);
        }
        let client_list = self.atom("_NET_CLIENT_LIST");
        let clients = self.read_u64_prop(self.root(), client_list, XA_WINDOW);
        for &raw in clients.iter().rev() {
            let win = ULongExt::from_u64(raw);
            if win != 0 && self.window_pid(win) == Some(self_pid) {
                return Some(win);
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

    fn set_borderless_and_skip_taskbar(&mut self, win: c_ulong) {
        let motif_atom = self.atom("_MOTIF_WM_HINTS");
        if motif_atom != NONE {
            // MotifWmHints { flags: MWM_HINTS_DECORATIONS (2), functions: 0, decorations: 0, input_mode: 0, status: 0 }
            let hints: [c_ulong; 5] = [2, 0, 0, 0, 0];
            // SAFETY: Writes 5 format-32 `c_ulong` elements to `_MOTIF_WM_HINTS`.
            unsafe {
                let _ = (self.api.change_property)(
                    self.dpy,
                    win,
                    motif_atom,
                    motif_atom,
                    32,
                    PROP_MODE_REPLACE,
                    hints.as_ptr().cast(),
                    5,
                );
            }
        }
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

    fn set_size_hints(&mut self, win: c_ulong, bounds: WindowResizeBounds) {
        let normal_hints = self.atom("WM_NORMAL_HINTS");
        if normal_hints == NONE {
            return;
        }
        // ICCCM WM_SIZE_HINTS layout: 18 32-bit `c_long` fields (flags at 0, min_w/h at 5..6, max_w/h at 7..8).
        let mut hints: [c_long; 18] = [0; 18];
        hints[0] = P_MIN_SIZE | P_MAX_SIZE;
        hints[5] = LongExt::from_cint(bounds.min_width.max(24));
        hints[6] = LongExt::from_cint(bounds.min_height.max(24));
        hints[7] = LongExt::from_cint(bounds.max_width.max(bounds.min_width.max(24)));
        hints[8] = LongExt::from_cint(bounds.max_height.max(bounds.min_height.max(24)));
        // SAFETY: Writes 18 format-32 `c_long` values to `WM_NORMAL_HINTS`.
        unsafe {
            let _ = (self.api.change_property)(
                self.dpy,
                win,
                normal_hints,
                XA_WM_SIZE_HINTS,
                32,
                PROP_MODE_REPLACE,
                hints.as_ptr().cast(),
                hints.len() as c_int,
            );
            let _ = (self.api.flush)(self.dpy);
        }
    }

    fn query_work_areas(&mut self) -> Vec<PhysicalRect> {
        let net_workarea = self.atom("_NET_WORKAREA");
        let global_wa =
            parse_net_workarea_quads(&self.read_u64_prop(self.root(), net_workarea, XA_CARDINAL))
                .into_iter()
                .next();

        if let (Some(get_mons), Some(free_mons)) =
            (self.api.xrr_get_monitors, self.api.xrr_free_monitors)
        {
            let mut nmon: c_int = 0;
            // SAFETY: Enumerates active XRandR monitors and frees buffer immediately.
            let ptr = unsafe { get_mons(self.dpy, self.root(), 1, &mut nmon) };
            if !ptr.is_null() && nmon > 0 {
                // SAFETY: `ptr` holds `nmon` initialized `XrrMonitorInfo` entries.
                let slice = unsafe { std::slice::from_raw_parts(ptr, nmon as usize) };
                let rects: Vec<PhysicalRect> = slice
                    .iter()
                    .filter(|m| m.width > 0 && m.height > 0)
                    .map(|m| {
                        let mon = PhysicalRect::new(m.x, m.y, m.width, m.height);
                        match global_wa {
                            Some(wa) => intersect_monitor_with_workarea(mon, wa),
                            None => mon,
                        }
                    })
                    .collect();
                // SAFETY: Balances `XRRGetMonitors`.
                unsafe {
                    free_mons(ptr);
                }
                if !rects.is_empty() {
                    return rects;
                }
            } else if !ptr.is_null() {
                // SAFETY: Frees non-null buffer returned by `XRRGetMonitors`.
                unsafe {
                    free_mons(ptr);
                }
            }
        }

        if let Some(wa) = global_wa {
            return vec![wa];
        }

        // SAFETY: Queries default screen dimensions as final fallback.
        let (w, h) = unsafe {
            let scr = (self.api.default_screen)(self.dpy);
            (
                (self.api.display_width)(self.dpy, scr),
                (self.api.display_height)(self.dpy, scr),
            )
        };
        if w > 0 && h > 0 {
            vec![PhysicalRect::new(0, 0, w, h)]
        } else {
            Vec::new()
        }
    }
}

fn resolve_target(conn: &mut FrameConn, cached_raw: usize) -> Option<c_ulong> {
    if cached_raw != 0 {
        let win = ULongExt::from_usize(cached_raw);
        if conn.window_rect(win).is_some() {
            return Some(win);
        }
    }
    conn.find_own_window()
}

pub fn remember_main_window() -> Option<NativeWindowHandle> {
    with_conn(|conn| {
        let win = conn.find_own_window()?;
        conn.set_borderless_and_skip_taskbar(win);
        NativeWindowHandle::new(ULongExt::to_usize(win))
    })
    .flatten()
}

pub fn configure_shadow_frame(raw: usize) {
    let _ = with_conn(|conn| {
        if let Some(win) = resolve_target(conn, raw) {
            conn.set_borderless_and_skip_taskbar(win);
        }
    });
}

pub fn set_topmost(raw: usize, topmost: bool) {
    let _ = with_conn(|conn| {
        if let Some(win) = resolve_target(conn, raw) {
            conn.set_window_above(win, topmost);
        }
    });
}

pub fn set_resize_bounds(raw: usize, bounds: WindowResizeBounds) {
    let _ = with_conn(|conn| {
        if let Some(win) = resolve_target(conn, raw) {
            conn.set_size_hints(win, bounds);
        }
    });
}

pub fn begin_native_drag(raw: usize) {
    let _ = with_conn(|conn| {
        let Some(win) = resolve_target(conn, raw) else {
            return;
        };
        let Some(pt) = conn.query_pointer_root() else {
            return;
        };
        let atom = conn.atom("_NET_WM_MOVERESIZE");
        conn.send_root_client_msg(
            win,
            atom,
            [
                LongExt::from_cint(pt.x),
                LongExt::from_cint(pt.y),
                NET_WM_MOVERESIZE_MOVE,
                1,
                1,
            ],
        );
    });
}

pub fn begin_native_resize(raw: usize, edge: WindowResizeEdge) {
    let _ = with_conn(|conn| {
        let Some(win) = resolve_target(conn, raw) else {
            return;
        };
        let Some(pt) = conn.query_pointer_root() else {
            return;
        };
        let atom = conn.atom("_NET_WM_MOVERESIZE");
        let dir = LongExt::from_i64(x11_moveresize_direction(edge));
        conn.send_root_client_msg(
            win,
            atom,
            [
                LongExt::from_cint(pt.x),
                LongExt::from_cint(pt.y),
                dir,
                1,
                1,
            ],
        );
    });
}

pub fn visual_rect(raw: usize) -> Option<PhysicalRect> {
    with_conn(|conn| {
        let win = resolve_target(conn, raw)?;
        conn.window_rect(win)
    })
    .flatten()
}

pub fn move_visual_to(raw: usize, x: i32, y: i32) -> bool {
    with_conn(|conn| {
        let Some(win) = resolve_target(conn, raw) else {
            return false;
        };
        // SAFETY: Translates `win` without altering its size or focus.
        unsafe {
            let _ = (conn.api.move_window)(conn.dpy, win, x, y);
            let _ = (conn.api.flush)(conn.dpy);
        }
        true
    })
    .unwrap_or(false)
}

pub fn apply_visual_bounds(raw: usize, rect: PhysicalRect, topmost: Option<bool>) -> bool {
    with_conn(|conn| {
        let Some(win) = resolve_target(conn, raw) else {
            return false;
        };
        if let Some(top) = topmost {
            conn.set_window_above(win, top);
        }
        // SAFETY: Moves and resizes `win` atomically on the open X11 Display.
        unsafe {
            let _ = (conn.api.move_resize_window)(
                conn.dpy,
                win,
                rect.x,
                rect.y,
                rect.width.max(24) as c_uint,
                rect.height.max(24) as c_uint,
            );
            let _ = (conn.api.flush)(conn.dpy);
        }
        true
    })
    .unwrap_or(false)
}

pub fn resize_clamped(
    raw: usize,
    width: i32,
    height: i32,
    preferred_origin: Option<PhysicalPoint>,
    edge_margin: i32,
) -> Option<PhysicalPoint> {
    with_conn(|conn| {
        let win = resolve_target(conn, raw)?;
        let preferred = preferred_origin.or_else(|| {
            let cur = conn.window_rect(win)?;
            Some(PhysicalPoint { x: cur.x, y: cur.y })
        })?;
        let areas = conn.query_work_areas();
        let work = select_work_area_for_point(&areas, preferred).or_else(|| {
            conn.query_pointer_root()
                .and_then(|pt| select_work_area_for_point(&areas, pt))
        })?;
        let clamped = clamp_rect_to_work_area(
            PhysicalRect::new(preferred.x, preferred.y, width, height),
            work,
            edge_margin,
        );
        // SAFETY: Updates window position and size to clamped physical bounds.
        unsafe {
            let _ = (conn.api.move_resize_window)(
                conn.dpy,
                win,
                clamped.x,
                clamped.y,
                width.max(24) as c_uint,
                height.max(24) as c_uint,
            );
            let _ = (conn.api.flush)(conn.dpy);
        }
        Some(clamped)
    })
    .flatten()
}

pub fn flush_paint() {
    let _ = with_conn(|conn| {
        // SAFETY: Synchronizes queued X11 rendering commands with the server.
        unsafe {
            let _ = (conn.api.sync)(conn.dpy, 0);
        }
    });
}
