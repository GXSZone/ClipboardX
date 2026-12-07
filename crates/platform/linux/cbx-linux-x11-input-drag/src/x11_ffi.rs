//! Minimal dynamic `libX11.so.6` and `libXtst.so.6` FFI bindings for X11 input and XDND drag-out.

use std::ffi::{c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

use cbx_plat_input::x11_keymap_has_keycode;

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

pub(crate) const CURRENT_TIME: c_ulong = 0;
pub(crate) const NONE: c_ulong = 0;
pub(crate) const ANY_PROPERTY_TYPE: c_ulong = 0;
pub(crate) const PROP_MODE_REPLACE: c_int = 0;
pub(crate) const GRAB_MODE_ASYNC: c_int = 1;

pub(crate) const XA_ATOM: c_ulong = 4;
pub(crate) const XA_WINDOW: c_ulong = 33;

pub(crate) const BUTTON_PRESS: c_int = 4;
pub(crate) const BUTTON_RELEASE: c_int = 5;
pub(crate) const MOTION_NOTIFY: c_int = 6;
pub(crate) const SELECTION_REQUEST: c_int = 30;
pub(crate) const SELECTION_NOTIFY: c_int = 31;
pub(crate) const CLIENT_MESSAGE: c_int = 33;

pub(crate) const BUTTON_PRESS_MASK: c_long = 1 << 2;
pub(crate) const BUTTON_RELEASE_MASK: c_long = 1 << 3;
pub(crate) const POINTER_MOTION_MASK: c_long = 1 << 6;

pub(crate) const BUTTON1_MASK: c_uint = 1 << 8;
pub(crate) const BUTTON2_MASK: c_uint = 1 << 9;
pub(crate) const BUTTON3_MASK: c_uint = 1 << 10;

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
}

impl X11ULongExt for u64 {
    fn to_u64(self) -> u64 {
        self
    }

    fn from_u64(v: u64) -> Self {
        v
    }
}

impl X11ULongExt for u32 {
    fn to_u64(self) -> u64 {
        u64::from(self)
    }

    fn from_u64(v: u64) -> Self {
        v as u32
    }
}

trait X11LongExt: Copy {
    fn to_i64(self) -> i64;
    fn from_i64(v: i64) -> Self;
    fn from_u32(v: u32) -> Self;
}

impl X11LongExt for i64 {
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

impl X11LongExt for i32 {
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

pub(crate) fn ulong_to_u64(v: c_ulong) -> u64 {
    X11ULongExt::to_u64(v)
}

pub(crate) fn u64_to_ulong(v: u64) -> c_ulong {
    X11ULongExt::from_u64(v)
}

pub(crate) fn clong_to_i64(v: c_long) -> i64 {
    X11LongExt::to_i64(v)
}

pub(crate) fn i64_to_clong(v: i64) -> c_long {
    X11LongExt::from_i64(v)
}

pub(crate) fn u32_to_clong(v: u32) -> c_long {
    X11LongExt::from_u32(v)
}

pub(crate) fn ulong_to_clong(v: c_ulong) -> c_long {
    i64_to_clong(ulong_to_u64(v) as i64)
}

pub(crate) fn clong_to_ulong(v: c_long) -> c_ulong {
    u64_to_ulong(clong_to_i64(v) as u64)
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct XClientMessageData {
    pub(crate) l: [c_long; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct XClientMessageEvent {
    pub(crate) event_type: c_int,
    pub(crate) _serial: c_ulong,
    pub(crate) _send_event: c_int,
    pub(crate) _display: *mut c_void,
    pub(crate) _window: c_ulong,
    pub(crate) message_type: c_ulong,
    pub(crate) _format: c_int,
    pub(crate) data: XClientMessageData,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct XButtonEvent {
    pub(crate) _event_type: c_int,
    pub(crate) _serial: c_ulong,
    pub(crate) _send_event: c_int,
    pub(crate) _display: *mut c_void,
    pub(crate) _window: c_ulong,
    pub(crate) _root: c_ulong,
    pub(crate) _subwindow: c_ulong,
    pub(crate) time: c_ulong,
    pub(crate) _x: c_int,
    pub(crate) _y: c_int,
    pub(crate) _x_root: c_int,
    pub(crate) _y_root: c_int,
    pub(crate) _state: c_uint,
    pub(crate) button: c_uint,
    pub(crate) _same_screen: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct XMotionEvent {
    pub(crate) _event_type: c_int,
    pub(crate) _serial: c_ulong,
    pub(crate) _send_event: c_int,
    pub(crate) _display: *mut c_void,
    pub(crate) _window: c_ulong,
    pub(crate) _root: c_ulong,
    pub(crate) _subwindow: c_ulong,
    pub(crate) time: c_ulong,
    pub(crate) _x: c_int,
    pub(crate) _y: c_int,
    pub(crate) x_root: c_int,
    pub(crate) y_root: c_int,
    pub(crate) _state: c_uint,
    pub(crate) _is_hint: c_char,
    pub(crate) _same_screen: c_int,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct XSelectionRequestEvent {
    pub(crate) _event_type: c_int,
    pub(crate) _serial: c_ulong,
    pub(crate) _send_event: c_int,
    pub(crate) _display: *mut c_void,
    pub(crate) _owner: c_ulong,
    pub(crate) requestor: c_ulong,
    pub(crate) selection: c_ulong,
    pub(crate) target: c_ulong,
    pub(crate) property: c_ulong,
    pub(crate) time: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct XSelectionEvent {
    pub(crate) event_type: c_int,
    pub(crate) _serial: c_ulong,
    pub(crate) _send_event: c_int,
    pub(crate) _display: *mut c_void,
    pub(crate) _requestor: c_ulong,
    pub(crate) _selection: c_ulong,
    pub(crate) _target: c_ulong,
    pub(crate) property: c_ulong,
    pub(crate) _time: c_ulong,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) union XEvent {
    pub(crate) event_type: c_int,
    pub(crate) button: XButtonEvent,
    pub(crate) motion: XMotionEvent,
    pub(crate) client: XClientMessageEvent,
    pub(crate) sel_req: XSelectionRequestEvent,
    pub(crate) sel_notify: XSelectionEvent,
    pub(crate) _pad: [c_long; 24],
}

type XTestQueryExtensionFn =
    unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> c_int;
type XTestFakeKeyEventFn = unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int;

pub(crate) struct InputDragX11Api {
    init_threads: unsafe extern "C" fn() -> c_int,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    pub(crate) close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
    pub(crate) default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    pub(crate) intern_atom: unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong,
    pub(crate) set_selection_owner:
        unsafe extern "C" fn(*mut c_void, c_ulong, c_ulong, c_ulong) -> c_int,
    pub(crate) get_window_property: unsafe extern "C" fn(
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
    pub(crate) change_property: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_ulong,
        c_ulong,
        c_int,
        c_int,
        *const c_uchar,
        c_int,
    ) -> c_int,
    pub(crate) query_pointer: unsafe extern "C" fn(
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
    pub(crate) query_keymap: unsafe extern "C" fn(*mut c_void, *mut c_char) -> c_int,
    pub(crate) keysym_to_keycode: unsafe extern "C" fn(*mut c_void, c_ulong) -> u8,
    pub(crate) translate_coordinates: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_ulong,
        c_int,
        c_int,
        *mut c_int,
        *mut c_int,
        *mut c_ulong,
    ) -> c_int,
    pub(crate) send_event:
        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_long, *mut XEvent) -> c_int,
    pub(crate) create_simple_window: unsafe extern "C" fn(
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
    pub(crate) destroy_window: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
    pub(crate) grab_pointer: unsafe extern "C" fn(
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
    pub(crate) ungrab_pointer: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int,
    pub(crate) pending: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub(crate) next_event: unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int,
    pub(crate) flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    pub(crate) free: unsafe extern "C" fn(*mut c_void) -> c_int,
    xtest_query_extension: Option<XTestQueryExtensionFn>,
    xtest_fake_key_event: Option<XTestFakeKeyEventFn>,
}

// SAFETY: Resolved dynamic library function pointers remain immutable for the process lifetime.
unsafe impl Send for InputDragX11Api {}
// SAFETY: Function pointers are stateless; shared `Display*` access is serialized behind `Mutex`.
unsafe impl Sync for InputDragX11Api {}

pub(crate) struct InputX11Conn {
    api: &'static InputDragX11Api,
    dpy: *mut c_void,
    xtest_supported: Option<bool>,
}

// SAFETY: `InputX11Conn` is exclusively owned inside `INPUT_SESSION`'s `Mutex`.
unsafe impl Send for InputX11Conn {}

impl Drop for InputX11Conn {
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

static INPUT_DRAG_API: OnceLock<Option<InputDragX11Api>> = OnceLock::new();
static INPUT_SESSION: Mutex<Option<InputX11Conn>> = Mutex::new(None);
static X11_THREADS_INIT: Once = Once::new();

fn has_display_env() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn ensure_x11_threads_initialized(api: &InputDragX11Api) {
    X11_THREADS_INIT.call_once(|| {
        // SAFETY: `XInitThreads` is idempotent in libX11 and runs before every `XOpenDisplay`.
        unsafe {
            let _ = (api.init_threads)();
        }
    });
}

/// Ensures `XInitThreads()` has been invoked before external X11 consumers (such as `global-hotkey`)
/// open their own Xlib connections.
pub(crate) fn init_x11_threads_if_available() {
    if let Some(api) = x11() {
        ensure_x11_threads_initialized(api);
    }
}

/// Opens a new X11 `Display*` after guaranteeing `XInitThreads()` has completed.
pub(crate) fn open_x11_display(api: &InputDragX11Api) -> *mut c_void {
    ensure_x11_threads_initialized(api);
    // SAFETY: `XInitThreads` has been invoked via `ensure_x11_threads_initialized`; opens `$DISPLAY`.
    unsafe { (api.open_display)(null()) }
}

pub(crate) fn x11() -> Option<&'static InputDragX11Api> {
    if !has_display_env() {
        return None;
    }
    INPUT_DRAG_API
        .get_or_init(|| {
            // SAFETY: Dynamically resolves `libX11.so.6` and optional `libXtst.so.6` symbols once.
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

                let xtst = dlopen(c"libXtst.so.6".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
                let (xtest_query_extension, xtest_fake_key_event) = if !xtst.is_null() {
                    let q = dlsym(xtst, c"XTestQueryExtension".as_ptr());
                    let fk = dlsym(xtst, c"XTestFakeKeyEvent".as_ptr());
                    if !q.is_null() && !fk.is_null() {
                        (
                            Some(std::mem::transmute::<*mut c_void, XTestQueryExtensionFn>(q)),
                            Some(std::mem::transmute::<*mut c_void, XTestFakeKeyEventFn>(fk)),
                        )
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let api = InputDragX11Api {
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
                    sync: sym!(c"XSync", unsafe extern "C" fn(*mut c_void, c_int) -> c_int),
                    free: sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int),
                    xtest_query_extension,
                    xtest_fake_key_event,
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

pub(crate) fn with_x11<R>(f: impl FnOnce(&mut InputX11Conn) -> R) -> Option<R> {
    let api = x11()?;
    let mut guard = INPUT_SESSION.lock().ok()?;
    if guard.is_none() {
        let dpy = open_x11_display(api);
        if dpy.is_null() {
            return None;
        }
        *guard = Some(InputX11Conn {
            api,
            dpy,
            xtest_supported: None,
        });
    }
    guard.as_mut().map(f)
}

pub(crate) fn read_single_long_prop_raw(
    api: &InputDragX11Api,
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
    // SAFETY: Queries a single format-32 property value on `win` and frees the buffer via `XFree`.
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
        // SAFETY: `actual_format == 32` stores at least 1 `c_long`; `read_unaligned` avoids alignment UB.
        Some(unsafe { std::ptr::read_unaligned(data.cast::<c_long>()) })
    } else {
        None
    };
    // SAFETY: Releases the property buffer allocated by `XGetWindowProperty`.
    unsafe {
        let _ = (api.free)(data.cast());
    }
    val
}

impl InputX11Conn {
    fn root(&self) -> c_ulong {
        // SAFETY: `self.dpy` is an active X11 Display connection.
        unsafe { (self.api.default_root_window)(self.dpy) }
    }

    pub(crate) fn query_pointer_mask(&self) -> Option<c_uint> {
        let mut qr_root: c_ulong = 0;
        let mut qr_child: c_ulong = 0;
        let mut rx: c_int = 0;
        let mut ry: c_int = 0;
        let mut wx: c_int = 0;
        let mut wy: c_int = 0;
        let mut mask: c_uint = 0;
        // SAFETY: Queries root pointer button/modifier bitmask on `self.dpy`.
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
        if ok != 0 { Some(mask) } else { None }
    }

    pub(crate) fn read_keymap(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        // SAFETY: `XQueryKeymap` populates 32 bytes representing active physical keycodes.
        unsafe {
            let _ = (self.api.query_keymap)(self.dpy, out.as_mut_ptr().cast::<c_char>());
        }
        out
    }

    pub(crate) fn keysym_to_keycode(&self, keysym: c_ulong) -> u8 {
        // SAFETY: Translates an X11 KeySym into a hardware keycode (`0` if unmapped).
        unsafe { (self.api.keysym_to_keycode)(self.dpy, keysym) }
    }

    pub(crate) fn keymap_is_any_sym_down(&self, keymap: &[u8; 32], syms: &[u64]) -> bool {
        syms.iter().any(|&sym| {
            let kc = self.keysym_to_keycode(u64_to_ulong(sym));
            x11_keymap_has_keycode(keymap, kc)
        })
    }

    pub(crate) fn xtest_supported(&mut self) -> bool {
        if let Some(cached) = self.xtest_supported {
            return cached;
        }
        let supported = match (
            self.api.xtest_query_extension,
            self.api.xtest_fake_key_event,
        ) {
            (Some(query_ext), Some(_)) => {
                let mut event_base: c_int = 0;
                let mut error_base: c_int = 0;
                let mut major: c_int = 0;
                let mut minor: c_int = 0;
                // SAFETY: Probes server-side XTEST extension availability on `self.dpy`.
                let ok = unsafe {
                    query_ext(
                        self.dpy,
                        &mut event_base,
                        &mut error_base,
                        &mut major,
                        &mut minor,
                    )
                };
                ok != 0
            }
            _ => false,
        };
        self.xtest_supported = Some(supported);
        supported
    }

    pub(crate) fn xtest_fake_key(&self, keycode: u8, is_press: bool) -> bool {
        let Some(fake_key) = self.api.xtest_fake_key_event else {
            return false;
        };
        if keycode == 0 {
            return false;
        }
        let press_flag: c_int = if is_press { 1 } else { 0 };
        // SAFETY: Dispatches a synthetic hardware key event on `self.dpy`.
        let status = unsafe { fake_key(self.dpy, c_uint::from(keycode), press_flag, CURRENT_TIME) };
        status != 0
    }

    pub(crate) fn sync(&self) {
        // SAFETY: Flushes and synchronizes all pending X11 requests on `self.dpy`.
        unsafe {
            let _ = (self.api.sync)(self.dpy, 0);
        }
    }
}
