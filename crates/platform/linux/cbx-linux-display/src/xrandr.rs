//! Minimal `dlopen` X11 + XRandR query layer for Linux display topology and fullscreen checks.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_long, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, Once, OnceLock};

use cbx_model::{PhysicalPoint, PhysicalRect};
use cbx_plat_display::MonitorWorkArea;

use crate::geometry::{
    intersect_monitor_with_workarea, parse_net_workarea_quads, rect_center, rect_covers_display,
    select_work_area_for_point, wayland_fallback_monitors,
};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const NONE: c_ulong = 0;
const XA_ATOM: c_ulong = 4;
const XA_CARDINAL: c_ulong = 6;
const XA_WINDOW: c_ulong = 33;

type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

unsafe extern "C" fn x11_ignore_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

trait ULongConv: Copy {
    fn to_u64(self) -> u64;
    fn from_u64(v: u64) -> Self;
    fn to_usize(self) -> usize;
}

impl ULongConv for u64 {
    fn to_u64(self) -> u64 {
        self
    }
    fn from_u64(v: u64) -> Self {
        v
    }
    fn to_usize(self) -> usize {
        self as usize
    }
}

impl ULongConv for u32 {
    fn to_u64(self) -> u64 {
        u64::from(self)
    }
    fn from_u64(v: u64) -> Self {
        v as u32
    }
    fn to_usize(self) -> usize {
        self as usize
    }
}

#[repr(C)]
struct XrrMonitorInfo {
    _name: c_ulong,
    primary: c_int,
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

struct X11DisplayApi {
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
    xrr_get_monitors: Option<
        unsafe extern "C" fn(*mut c_void, c_ulong, c_int, *mut c_int) -> *mut XrrMonitorInfo,
    >,
    xrr_free_monitors: Option<unsafe extern "C" fn(*mut XrrMonitorInfo)>,
}

// SAFETY: Resolved dynamic library function pointers remain valid and immutable for process lifetime.
unsafe impl Send for X11DisplayApi {}
// SAFETY: Shared Display access is strictly serialized behind `DISPLAY_CONN`'s `Mutex`.
unsafe impl Sync for X11DisplayApi {}

struct DisplayConn {
    api: &'static X11DisplayApi,
    dpy: *mut c_void,
    atoms: HashMap<&'static str, c_ulong>,
}

// SAFETY: Exclusively owned inside `DISPLAY_CONN: Mutex<Option<DisplayConn>>`.
unsafe impl Send for DisplayConn {}

impl Drop for DisplayConn {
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

static DISPLAY_API: OnceLock<Option<X11DisplayApi>> = OnceLock::new();
static DISPLAY_CONN: Mutex<Option<DisplayConn>> = Mutex::new(None);

fn has_display_env() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn is_wayland_env() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var("XDG_SESSION_TYPE")
            .ok()
            .is_some_and(|s| s.eq_ignore_ascii_case("wayland"))
}

fn load_api() -> Option<&'static X11DisplayApi> {
    if !has_display_env() {
        return None;
    }
    DISPLAY_API
        .get_or_init(|| {
            // SAFETY: Dynamically resolves minimal libX11 + optional libXrandr symbols once and
            // installs a non-fatal error handler to prevent `BadWindow` races from aborting.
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

                let api = X11DisplayApi {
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

fn with_conn<R>(f: impl FnOnce(&mut DisplayConn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = DISPLAY_CONN.lock().ok()?;
    if guard.is_none() {
        // SAFETY: Opens one persistent X11 connection serialized by `DISPLAY_CONN`.
        let dpy = unsafe { (api.open_display)(null()) };
        if dpy.is_null() {
            return None;
        }
        *guard = Some(DisplayConn {
            api,
            dpy,
            atoms: HashMap::with_capacity(8),
        });
    }
    guard.as_mut().map(f)
}

impl DisplayConn {
    fn root(&self) -> c_ulong {
        // SAFETY: `self.dpy` is a valid open X11 Display.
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
        // SAFETY: Queries 32-bit property array on `win` and immediately frees the Xlib buffer.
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
            let count = ULongConv::to_usize(nitems);
            out.reserve(count);
            let step = std::mem::size_of::<c_ulong>();
            for i in 0..count {
                // SAFETY: Format-32 properties store `count` `c_ulong` elements; `read_unaligned` avoids alignment UB.
                let val = unsafe { std::ptr::read_unaligned(data.add(i * step).cast::<c_ulong>()) };
                out.push(ULongConv::to_u64(val));
            }
        }
        // SAFETY: `data` was allocated by `XGetWindowProperty`.
        unsafe {
            let _ = (self.api.free)(data.cast());
        }
        out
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

    fn query_xrandr_monitors(&self) -> Option<Vec<(PhysicalRect, bool)>> {
        let (get_mons, free_mons) = (self.api.xrr_get_monitors?, self.api.xrr_free_monitors?);
        let mut nmon: c_int = 0;
        // SAFETY: Enumerates active XRandR monitors and frees the returned buffer before returning.
        let ptr = unsafe { get_mons(self.dpy, self.root(), 1, &mut nmon) };
        if ptr.is_null() || nmon <= 0 {
            if !ptr.is_null() {
                // SAFETY: Balances non-null `XRRGetMonitors` result.
                unsafe {
                    free_mons(ptr);
                }
            }
            return None;
        }
        // SAFETY: `ptr` points to `nmon` initialized `XrrMonitorInfo` entries.
        let slice = unsafe { std::slice::from_raw_parts(ptr, nmon as usize) };
        let mut out = Vec::with_capacity(slice.len());
        for mon in slice {
            if mon.width > 0 && mon.height > 0 {
                out.push((
                    PhysicalRect::new(mon.x, mon.y, mon.width, mon.height),
                    mon.primary != 0,
                ));
            }
        }
        // SAFETY: Frees XRandR monitor array.
        unsafe {
            free_mons(ptr);
        }
        (!out.is_empty()).then_some(out)
    }

    fn default_screen_rect(&self) -> Option<PhysicalRect> {
        // SAFETY: Queries default X11 screen pixel dimensions.
        let (w, h) = unsafe {
            let scr = (self.api.default_screen)(self.dpy);
            (
                (self.api.display_width)(self.dpy, scr),
                (self.api.display_height)(self.dpy, scr),
            )
        };
        (w > 0 && h > 0).then_some(PhysicalRect::new(0, 0, w, h))
    }

    fn all_monitor_work_areas(&mut self) -> Vec<MonitorWorkArea> {
        let net_workarea = self.atom("_NET_WORKAREA");
        let global_wa =
            parse_net_workarea_quads(&self.read_u64_prop(self.root(), net_workarea, XA_CARDINAL))
                .into_iter()
                .next();

        if let Some(monitors) = self.query_xrandr_monitors() {
            let has_primary = monitors.iter().any(|(_, primary)| *primary);
            let areas: Vec<MonitorWorkArea> = monitors
                .into_iter()
                .enumerate()
                .map(|(idx, (rect, primary))| MonitorWorkArea {
                    rect: match global_wa {
                        Some(wa) => intersect_monitor_with_workarea(rect, wa),
                        None => rect,
                    },
                    scale_factor: 1.0,
                    is_primary: if has_primary { primary } else { idx == 0 },
                })
                .collect();
            if !areas.is_empty() {
                return areas;
            }
        }

        if let Some(wa) = global_wa {
            return vec![MonitorWorkArea {
                rect: wa,
                scale_factor: 1.0,
                is_primary: true,
            }];
        }

        if let Some(rect) = self.default_screen_rect() {
            return vec![MonitorWorkArea {
                rect,
                scale_factor: 1.0,
                is_primary: true,
            }];
        }

        Vec::new()
    }

    fn active_window(&mut self) -> Option<c_ulong> {
        let atom = self.atom("_NET_ACTIVE_WINDOW");
        if let Some(&w) = self.read_u64_prop(self.root(), atom, XA_WINDOW).first()
            && w != 0
        {
            return Some(ULongConv::from_u64(w));
        }
        let mut focus_win: c_ulong = 0;
        let mut revert: c_int = 0;
        // SAFETY: Falls back to `XGetInputFocus` when `_NET_ACTIVE_WINDOW` is absent.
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

    fn window_rect(&self, win: c_ulong) -> Option<PhysicalRect> {
        let mut geom_root: c_ulong = 0;
        let mut x: c_int = 0;
        let mut y: c_int = 0;
        let mut w: c_uint = 0;
        let mut h: c_uint = 0;
        let mut border: c_uint = 0;
        let mut depth: c_uint = 0;
        // SAFETY: Queries dimensions of `win`.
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
        // SAFETY: Translates `(0, 0)` of `win` into root window coordinates.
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
        Some(PhysicalRect::new(root_x, root_y, w as i32, h as i32))
    }

    fn window_has_net_wm_state(&mut self, win: c_ulong, state_name: &'static str) -> bool {
        let wm_state = self.atom("_NET_WM_STATE");
        let target = self.atom(state_name);
        if wm_state == NONE || target == NONE {
            return false;
        }
        let target_u64 = ULongConv::to_u64(target);
        self.read_u64_prop(win, wm_state, XA_ATOM)
            .into_iter()
            .any(|atom| atom == target_u64)
    }

    fn find_own_main_window(&mut self) -> Option<c_ulong> {
        let self_pid = std::process::id();
        if let Some(active) = self.active_window()
            && self.window_pid(active) == Some(self_pid)
        {
            return Some(active);
        }
        let client_list = self.atom("_NET_CLIENT_LIST");
        let clients = self.read_u64_prop(self.root(), client_list, XA_WINDOW);
        for &raw in clients.iter().rev() {
            let win = ULongConv::from_u64(raw);
            if win != 0 && self.window_pid(win) == Some(self_pid) {
                return Some(win);
            }
        }
        None
    }
}

pub fn cursor_screen_pos() -> Option<PhysicalPoint> {
    with_conn(|conn| conn.query_pointer_root()).flatten()
}

pub fn all_monitor_work_areas() -> Vec<MonitorWorkArea> {
    let x11_areas = with_conn(|conn| conn.all_monitor_work_areas()).unwrap_or_default();
    if !x11_areas.is_empty() {
        return x11_areas;
    }
    if is_wayland_env() {
        return wayland_fallback_monitors();
    }
    Vec::new()
}

pub fn work_area_at(phys_x: i32, phys_y: i32) -> Option<PhysicalRect> {
    let areas = all_monitor_work_areas();
    select_work_area_for_point(
        &areas,
        PhysicalPoint {
            x: phys_x,
            y: phys_y,
        },
    )
}

pub fn main_window_work_area() -> Option<PhysicalRect> {
    let x11_hit = with_conn(|conn| {
        let areas = conn.all_monitor_work_areas();
        if let Some(win) = conn.find_own_main_window()
            && let Some(rect) = conn.window_rect(win)
        {
            return select_work_area_for_point(&areas, rect_center(rect));
        }
        conn.query_pointer_root()
            .and_then(|pt| select_work_area_for_point(&areas, pt))
            .or_else(|| areas.first().map(|m| m.rect))
    })
    .flatten();
    if x11_hit.is_some() {
        return x11_hit;
    }
    is_wayland_env().then_some(crate::geometry::WAYLAND_FALLBACK_WORK_AREA)
}

pub fn cursor_monitor_work_area() -> Option<PhysicalRect> {
    let x11_hit = with_conn(|conn| {
        let pt = conn.query_pointer_root()?;
        let areas = conn.all_monitor_work_areas();
        select_work_area_for_point(&areas, pt)
    })
    .flatten();
    if x11_hit.is_some() {
        return x11_hit;
    }
    is_wayland_env().then_some(crate::geometry::WAYLAND_FALLBACK_WORK_AREA)
}

pub fn probe_fullscreen() -> bool {
    with_conn(|conn| {
        let Some(win) = conn.active_window() else {
            return false;
        };
        if conn.window_pid(win) == Some(std::process::id()) {
            return false;
        }
        if conn.window_has_net_wm_state(win, "_NET_WM_STATE_FULLSCREEN") {
            return true;
        }
        let Some(win_rect) = conn.window_rect(win) else {
            return false;
        };
        if let Some(monitors) = conn.query_xrandr_monitors() {
            return monitors
                .into_iter()
                .any(|(mon_rect, _)| rect_covers_display(win_rect, mon_rect, 2));
        }
        if let Some(screen) = conn.default_screen_rect() {
            return rect_covers_display(win_rect, screen, 2);
        }
        false
    })
    .unwrap_or(false)
}
