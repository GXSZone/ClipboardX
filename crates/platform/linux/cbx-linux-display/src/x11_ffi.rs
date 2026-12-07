//! Minimal dynamic `libX11.so.6` and `libXrandr.so.2` loader for Linux display geometry queries.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_ushort, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

use cbx_model::ScreenRect;

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const NONE: c_ulong = 0;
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

#[repr(C)]
struct XrrScreenResources {
    _timestamp: c_ulong,
    _config_timestamp: c_ulong,
    ncrtc: c_int,
    crtcs: *mut c_ulong,
    _noutput: c_int,
    _outputs: *mut c_ulong,
    _nmode: c_int,
    _modes: *mut c_void,
}

#[repr(C)]
struct XrrCrtcInfo {
    _timestamp: c_ulong,
    x: c_int,
    y: c_int,
    width: c_uint,
    height: c_uint,
    mode: c_ulong,
    _rotation: c_ushort,
    noutput: c_int,
    _outputs: *mut c_ulong,
    _rotations: c_ushort,
    _npossible: c_int,
    _possible: *mut c_ulong,
}

type XrrGetMonitorsFn =
    unsafe extern "C" fn(*mut c_void, c_ulong, c_int, *mut c_int) -> *mut XrrMonitorInfo;
type XrrFreeMonitorsFn = unsafe extern "C" fn(*mut XrrMonitorInfo);
type XrrGetScreenResourcesCurrentFn =
    unsafe extern "C" fn(*mut c_void, c_ulong) -> *mut XrrScreenResources;
type XrrFreeScreenResourcesFn = unsafe extern "C" fn(*mut XrrScreenResources);
type XrrGetCrtcInfoFn =
    unsafe extern "C" fn(*mut c_void, *mut XrrScreenResources, c_ulong) -> *mut XrrCrtcInfo;
type XrrFreeCrtcInfoFn = unsafe extern "C" fn(*mut XrrCrtcInfo);

struct DisplayX11Api {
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
    get_input_focus: unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    xrr_get_monitors: Option<XrrGetMonitorsFn>,
    xrr_free_monitors: Option<XrrFreeMonitorsFn>,
    xrr_get_screen_resources_current: Option<XrrGetScreenResourcesCurrentFn>,
    xrr_free_screen_resources: Option<XrrFreeScreenResourcesFn>,
    xrr_get_crtc_info: Option<XrrGetCrtcInfoFn>,
    xrr_free_crtc_info: Option<XrrFreeCrtcInfoFn>,
}

// SAFETY: Resolved dynamic library function pointers remain immutable for the process lifetime.
unsafe impl Send for DisplayX11Api {}
// SAFETY: Function pointers are stateless; `Display*` access is serialized behind `Mutex`.
unsafe impl Sync for DisplayX11Api {}

pub(crate) struct DisplayX11Conn {
    api: &'static DisplayX11Api,
    dpy: *mut c_void,
    atoms: HashMap<&'static str, c_ulong>,
}

// SAFETY: `DisplayX11Conn` is exclusively accessed while holding `DISPLAY_SESSION`'s `Mutex`.
unsafe impl Send for DisplayX11Conn {}

impl Drop for DisplayX11Conn {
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

static DISPLAY_API: OnceLock<Option<DisplayX11Api>> = OnceLock::new();
static DISPLAY_SESSION: Mutex<Option<DisplayX11Conn>> = Mutex::new(None);
static X11_THREADS_INIT: Once = Once::new();

fn has_display_env() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn ensure_x11_threads_initialized(api: &DisplayX11Api) {
    X11_THREADS_INIT.call_once(|| {
        // SAFETY: `XInitThreads` is idempotent in libX11 and enables internal Xlib thread locking
        // before any `XOpenDisplay` call in this crate.
        unsafe {
            let _ = (api.init_threads)();
        }
    });
}

fn open_x11_display(api: &DisplayX11Api) -> *mut c_void {
    ensure_x11_threads_initialized(api);
    // SAFETY: `XInitThreads` has been invoked via `ensure_x11_threads_initialized`, and passing
    // a null display name opens the active `$DISPLAY`.
    unsafe { (api.open_display)(null()) }
}

fn load_api() -> Option<&'static DisplayX11Api> {
    if !has_display_env() {
        return None;
    }
    DISPLAY_API
        .get_or_init(|| {
            // SAFETY: Dynamically resolves standard libX11 and optional libXrandr symbols via
            // `dlopen`/`dlsym`, initializes Xlib multithreading, and installs a non-fatal error handler.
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
                let (
                    xrr_get_monitors,
                    xrr_free_monitors,
                    xrr_get_screen_resources_current,
                    xrr_free_screen_resources,
                    xrr_get_crtc_info,
                    xrr_free_crtc_info,
                ) = if !xrr.is_null() {
                    let gm = dlsym(xrr, c"XRRGetMonitors".as_ptr());
                    let fm = dlsym(xrr, c"XRRFreeMonitors".as_ptr());
                    let mon_pair = if !gm.is_null() && !fm.is_null() {
                        (
                            Some(std::mem::transmute::<*mut c_void, XrrGetMonitorsFn>(gm)),
                            Some(std::mem::transmute::<*mut c_void, XrrFreeMonitorsFn>(fm)),
                        )
                    } else {
                        (None, None)
                    };

                    let gsr = dlsym(xrr, c"XRRGetScreenResourcesCurrent".as_ptr());
                    let fsr = dlsym(xrr, c"XRRFreeScreenResources".as_ptr());
                    let gci = dlsym(xrr, c"XRRGetCrtcInfo".as_ptr());
                    let fci = dlsym(xrr, c"XRRFreeCrtcInfo".as_ptr());
                    let crtc_tuple = if !gsr.is_null()
                        && !fsr.is_null()
                        && !gci.is_null()
                        && !fci.is_null()
                    {
                        (
                            Some(std::mem::transmute::<
                                *mut c_void,
                                XrrGetScreenResourcesCurrentFn,
                            >(gsr)),
                            Some(std::mem::transmute::<*mut c_void, XrrFreeScreenResourcesFn>(fsr)),
                            Some(std::mem::transmute::<*mut c_void, XrrGetCrtcInfoFn>(gci)),
                            Some(std::mem::transmute::<*mut c_void, XrrFreeCrtcInfoFn>(fci)),
                        )
                    } else {
                        (None, None, None, None)
                    };
                    (
                        mon_pair.0,
                        mon_pair.1,
                        crtc_tuple.0,
                        crtc_tuple.1,
                        crtc_tuple.2,
                        crtc_tuple.3,
                    )
                } else {
                    (None, None, None, None, None, None)
                };

                let api = DisplayX11Api {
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
                    get_input_focus: sym!(
                        c"XGetInputFocus",
                        unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int
                    ),
                    free: sym!(c"XFree", unsafe extern "C" fn(*mut c_void) -> c_int),
                    xrr_get_monitors,
                    xrr_free_monitors,
                    xrr_get_screen_resources_current,
                    xrr_free_screen_resources,
                    xrr_get_crtc_info,
                    xrr_free_crtc_info,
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

pub(crate) fn with_x11<R>(f: impl FnOnce(&mut DisplayX11Conn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = DISPLAY_SESSION.lock().ok()?;
    if guard.is_none() {
        let dpy = open_x11_display(api);
        if dpy.is_null() {
            return None;
        }
        *guard = Some(DisplayX11Conn {
            api,
            dpy,
            atoms: HashMap::with_capacity(12),
        });
    }
    guard.as_mut().map(f)
}

impl DisplayX11Conn {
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
        // SAFETY: Reads a format-32 X11 property buffer and frees it via `XFree`.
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
                // SAFETY: Format-32 items are stored as `c_ulong` elements by Xlib; `read_unaligned`
                // prevents alignment undefined behavior.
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

    fn query_xrandr_crtc_rects(&self) -> Option<Vec<ScreenRect>> {
        let get_res = self.api.xrr_get_screen_resources_current?;
        let free_res = self.api.xrr_free_screen_resources?;
        let get_crtc = self.api.xrr_get_crtc_info?;
        let free_crtc = self.api.xrr_free_crtc_info?;

        // SAFETY: Queries current XRandR screen resources without forcing hardware reprobe.
        let res_ptr = unsafe { get_res(self.dpy, self.root()) };
        if res_ptr.is_null() {
            return None;
        }
        // SAFETY: `res_ptr` is non-null and points to a valid `XrrScreenResources` struct.
        let (ncrtc, crtcs_ptr) = unsafe { ((*res_ptr).ncrtc, (*res_ptr).crtcs) };
        let mut rects = Vec::new();
        if ncrtc > 0 && !crtcs_ptr.is_null() {
            // SAFETY: `crtcs_ptr` holds `ncrtc` XIDs owned by `res_ptr`.
            let crtc_ids = unsafe { std::slice::from_raw_parts(crtcs_ptr, ncrtc as usize) };
            for &crtc_id in crtc_ids {
                // SAFETY: Queries CRTC geometry for `crtc_id` against `res_ptr`.
                let info_ptr = unsafe { get_crtc(self.dpy, res_ptr, crtc_id) };
                if info_ptr.is_null() {
                    continue;
                }
                // SAFETY: `info_ptr` is non-null until `free_crtc` is called below.
                let info = unsafe { &*info_ptr };
                if info.mode != NONE && info.noutput > 0 && info.width > 0 && info.height > 0 {
                    let w = i32::try_from(info.width).unwrap_or(i32::MAX);
                    let h = i32::try_from(info.height).unwrap_or(i32::MAX);
                    rects.push((
                        info.x,
                        info.y,
                        info.x.saturating_add(w),
                        info.y.saturating_add(h),
                    ));
                }
                // SAFETY: Balances `XRRGetCrtcInfo` with `XRRFreeCrtcInfo`.
                unsafe {
                    free_crtc(info_ptr);
                }
            }
        }
        // SAFETY: Balances `XRRGetScreenResourcesCurrent` with `XRRFreeScreenResources`.
        unsafe {
            free_res(res_ptr);
        }
        if rects.is_empty() { None } else { Some(rects) }
    }

    fn query_xrandr_monitor_rects(&self) -> Option<Vec<ScreenRect>> {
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

    pub(crate) fn query_xrandr_displays(&self) -> Option<Vec<ScreenRect>> {
        self.query_xrandr_crtc_rects()
            .or_else(|| self.query_xrandr_monitor_rects())
    }

    pub(crate) fn default_screen_dimensions(&self) -> Option<(i32, i32)> {
        // SAFETY: Queries default X11 screen dimensions in pixels.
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
