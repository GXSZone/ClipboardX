//! X11 desktop events on one dedicated connection and thread: `_NET_ACTIVE_WINDOW` property changes
//! on the root window (foreground switches) and XInput2 raw button events (desktop-wide pointer
//! presses and releases, delivered without grabbing the pointer). `libXi.so.6` is loaded
//! dynamically; without it only foreground events are reported.

use std::ffi::{c_char, c_int, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Instant;

use cbx_domain::ForegroundWindowToken;
use cbx_platform_shared::{
    ForegroundChange, ForegroundChangeSink, PointerButton, PointerButtonEvent, PointerButtonSink,
};

use super::x11::{X11Api, XEvent, load_x11_api, open_x11_display};

const RTLD_LAZY: c_int = 1;
const PROPERTY_CHANGE_MASK: i64 = 1 << 22;
const PROPERTY_NOTIFY: c_int = 28;
const GENERIC_EVENT: c_int = 35;
const XA_WINDOW: c_ulong = 33;
const XA_CARDINAL: c_ulong = 6;
const XI_ALL_MASTER_DEVICES: c_int = 1;
const XI_RAW_BUTTON_PRESS: c_int = 15;
const XI_RAW_BUTTON_RELEASE: c_int = 16;
/// How far below the root's child under the pointer to look for a window of this process.
const OWN_WINDOW_SEARCH_DEPTH: usize = 4;

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

type QueryExtensionFn =
    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_int, *mut c_int, *mut c_int) -> c_int;
type GetEventDataFn = unsafe extern "C" fn(*mut c_void, *mut GenericEventCookie) -> c_int;
type FreeEventDataFn = unsafe extern "C" fn(*mut c_void, *mut GenericEventCookie);
type XiQueryVersionFn = unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int;
type XiSelectEventsFn =
    unsafe extern "C" fn(*mut c_void, c_ulong, *mut XiEventMask, c_int) -> c_int;

#[repr(C)]
#[derive(Clone, Copy)]
struct GenericEventCookie {
    _event_type: c_int,
    _serial: c_ulong,
    _send_event: c_int,
    _display: *mut c_void,
    extension: c_int,
    evtype: c_int,
    _cookie: c_uint,
    data: *mut c_void,
}

#[repr(C)]
struct XiEventMask {
    deviceid: c_int,
    mask_len: c_int,
    mask: *mut c_uchar,
}

/// Leading fields of `XIRawEvent` up to `detail` (the button number).
#[repr(C)]
struct XiRawEventHead {
    _event_type: c_int,
    _serial: c_ulong,
    _send_event: c_int,
    _display: *mut c_void,
    _extension: c_int,
    _evtype: c_int,
    _time: c_ulong,
    _deviceid: c_int,
    _sourceid: c_int,
    detail: c_int,
}

struct XiApi {
    query_extension: QueryExtensionFn,
    get_event_data: GetEventDataFn,
    free_event_data: FreeEventDataFn,
    query_version: XiQueryVersionFn,
    select_events: XiSelectEventsFn,
}

static FOREGROUND_SINK: Mutex<Option<ForegroundChangeSink>> = Mutex::new(None);
static POINTER_SINK: Mutex<Option<PointerButtonSink>> = Mutex::new(None);
/// Whether the event thread runs, and whether it reports pointer buttons.
static STARTED: OnceLock<Option<bool>> = OnceLock::new();

fn sym<T: Copy>(handle: *mut c_void, name: &std::ffi::CStr) -> Option<T> {
    // SAFETY: `handle` is a live `dlopen` handle; the symbol is reinterpreted as the declared
    // C function type only when it exists.
    unsafe {
        let ptr = dlsym(handle, name.as_ptr());
        (!ptr.is_null()).then(|| std::mem::transmute_copy::<*mut c_void, T>(&ptr))
    }
}

fn load_xi_api() -> Option<XiApi> {
    // SAFETY: Opens already-installed shared libraries without global symbol export.
    let (x11, xi) = unsafe {
        (
            dlopen(c"libX11.so.6".as_ptr(), RTLD_LAZY),
            dlopen(c"libXi.so.6".as_ptr(), RTLD_LAZY),
        )
    };
    if x11.is_null() || xi.is_null() {
        return None;
    }
    Some(XiApi {
        query_extension: sym(x11, c"XQueryExtension")?,
        get_event_data: sym(x11, c"XGetEventData")?,
        free_event_data: sym(x11, c"XFreeEventData")?,
        query_version: sym(xi, c"XIQueryVersion")?,
        select_events: sym(xi, c"XISelectEvents")?,
    })
}

/// Installs, replaces or removes the foreground-change sink.
pub(crate) fn watch_foreground(sink: Option<ForegroundChangeSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = FOREGROUND_SINK.lock() {
        *slot = sink;
    }
    !start || ensure_started().is_some()
}

/// Installs, replaces or removes the pointer-button sink.
pub(crate) fn watch_pointer(sink: Option<PointerButtonSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = POINTER_SINK.lock() {
        *slot = sink;
    }
    !start || ensure_started() == Some(true)
}

/// Starts the event thread once; `None` when no X11 display is reachable, `Some(raw_buttons)`
/// otherwise.
fn ensure_started() -> Option<bool> {
    *STARTED.get_or_init(start_event_thread)
}

struct Watch {
    api: &'static X11Api,
    xi: Option<(XiApi, c_int)>,
    dpy: *mut c_void,
    root: c_ulong,
    active_atom: c_ulong,
    pid_atom: c_ulong,
}

// SAFETY: The connection is used only by the event thread after it is moved there.
unsafe impl Send for Watch {}

fn start_event_thread() -> Option<bool> {
    let api = load_x11_api()?;
    let dpy = open_x11_display(api);
    if dpy.is_null() {
        return None;
    }
    // SAFETY: `dpy` is a fresh connection owned by this watch.
    let (root, active_atom, pid_atom) = unsafe {
        (
            (api.default_root_window)(dpy),
            (api.intern_atom)(dpy, c"_NET_ACTIVE_WINDOW".as_ptr(), 0),
            (api.intern_atom)(dpy, c"_NET_WM_PID".as_ptr(), 0),
        )
    };
    // SAFETY: Subscribes this connection to root property changes.
    unsafe {
        let _ = (api.select_input)(dpy, root, PROPERTY_CHANGE_MASK as _);
    }
    let xi = load_xi_api().and_then(|xi| select_raw_buttons(&xi, dpy, root).map(|op| (xi, op)));
    let raw_buttons = xi.is_some();
    // SAFETY: Pushes the subscriptions to the server.
    unsafe {
        let _ = (api.flush)(dpy);
    }
    let watch = Watch {
        api,
        xi,
        dpy,
        root,
        active_atom,
        pid_atom,
    };
    match thread::Builder::new()
        .name("clipboardx-x11-desktop-events".to_owned())
        .spawn(move || run(&watch))
    {
        Ok(_) => Some(raw_buttons),
        Err(err) => {
            tracing::warn!(error = %err, "X11 desktop events are unavailable");
            None
        }
    }
}

/// Subscribes to XInput2 raw button events on the root window; returns the extension opcode.
fn select_raw_buttons(xi: &XiApi, dpy: *mut c_void, root: c_ulong) -> Option<c_int> {
    let (mut opcode, mut event, mut error) = (0, 0, 0);
    let (mut major, mut minor) = (2, 0);
    // SAFETY: Read-only extension queries on a live connection.
    let available = unsafe {
        (xi.query_extension)(
            dpy,
            c"XInputExtension".as_ptr(),
            &mut opcode,
            &mut event,
            &mut error,
        ) != 0
            && (xi.query_version)(dpy, &mut major, &mut minor) == 0
    };
    if !available {
        return None;
    }
    let mut bits = [0u8; 3];
    for evtype in [XI_RAW_BUTTON_PRESS, XI_RAW_BUTTON_RELEASE] {
        let bit = evtype as usize;
        bits[bit / 8] |= 1 << (bit % 8);
    }
    let mut mask = XiEventMask {
        deviceid: XI_ALL_MASTER_DEVICES,
        mask_len: bits.len() as c_int,
        mask: bits.as_mut_ptr(),
    };
    // SAFETY: `mask` points at `bits`, alive for the call.
    let status = unsafe { (xi.select_events)(dpy, root, &mut mask, 1) };
    (status == 0).then_some(opcode)
}

/// Pointer button for an X11 core button number; wheel "buttons" 4-7 are not buttons.
pub(crate) const fn button_for_detail(detail: c_int) -> Option<PointerButton> {
    match detail {
        1 => Some(PointerButton::Left),
        2 => Some(PointerButton::Middle),
        3 => Some(PointerButton::Right),
        8 => Some(PointerButton::Back),
        9 => Some(PointerButton::Forward),
        _ => None,
    }
}

impl Watch {
    fn window_property(&self, window: c_ulong, atom: c_ulong, kind: c_ulong) -> Option<c_ulong> {
        let (mut actual, mut format, mut items, mut after) = (0, 0, 0, 0);
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Reads one 32-bit item; the returned buffer is freed with `XFree`.
        unsafe {
            let ok = (self.api.get_window_property)(
                self.dpy,
                window,
                atom,
                0,
                1,
                0,
                kind,
                &mut actual,
                &mut format,
                &mut items,
                &mut after,
                &mut data,
            ) == 0;
            let value = (ok && items >= 1 && format == 32 && !data.is_null())
                .then(|| *(data as *const c_ulong));
            if !data.is_null() {
                let _ = (self.api.free)(data.cast());
            }
            value
        }
    }

    fn window_is_own(&self, window: c_ulong) -> bool {
        window != 0
            && self
                .window_property(window, self.pid_atom, XA_CARDINAL)
                .is_some_and(|pid| pid as u32 == std::process::id())
    }

    fn report_foreground(&self) {
        let Some(sink) = FOREGROUND_SINK.lock().ok().and_then(|slot| slot.clone()) else {
            return;
        };
        let window = self
            .window_property(self.root, self.active_atom, XA_WINDOW)
            .filter(|&w| w != 0);
        sink(ForegroundChange {
            occurred_at: Instant::now(),
            window: window.map(|w| ForegroundWindowToken(w as isize)),
            own_process: window.is_some_and(|w| self.window_is_own(w)),
        });
    }

    /// Pointer position and whether one of this process's windows is under it.
    fn pointer_context(&self) -> ((i32, i32), bool) {
        let (mut root_ret, mut child) = (0, 0);
        let (mut rx, mut ry, mut wx, mut wy, mut mask) = (0, 0, 0, 0, 0);
        // SAFETY: Read-only pointer query on the root window.
        unsafe {
            let _ = (self.api.query_pointer)(
                self.dpy,
                self.root,
                &mut root_ret,
                &mut child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            );
        }
        let mut own = false;
        let mut window = child;
        for _ in 0..OWN_WINDOW_SEARCH_DEPTH {
            if window == 0 {
                break;
            }
            if self.window_is_own(window) {
                own = true;
                break;
            }
            let mut next = 0;
            // SAFETY: Read-only pointer query to descend into the window under the pointer.
            unsafe {
                let _ = (self.api.query_pointer)(
                    self.dpy,
                    window,
                    &mut root_ret,
                    &mut next,
                    &mut rx,
                    &mut ry,
                    &mut wx,
                    &mut wy,
                    &mut mask,
                );
            }
            window = next;
        }
        ((rx, ry), own)
    }

    fn report_raw_button(&self, xi: &XiApi, opcode: c_int, event: &mut XEvent) {
        let cookie_ptr = (event as *mut XEvent).cast::<GenericEventCookie>();
        // SAFETY: A `GenericEvent` is laid out as `XGenericEventCookie` inside the event union.
        let extension = unsafe { (*cookie_ptr).extension };
        if extension != opcode {
            return;
        }
        // SAFETY: Fetches and later frees the cookie payload on this connection.
        if unsafe { (xi.get_event_data)(self.dpy, cookie_ptr) } == 0 {
            return;
        }
        // SAFETY: The cookie now owns valid `XIRawEvent` data for raw button event types.
        let (evtype, detail) = unsafe {
            let cookie = *cookie_ptr;
            let detail = if cookie.data.is_null() {
                0
            } else {
                (*(cookie.data as *const XiRawEventHead)).detail
            };
            (cookie.evtype, detail)
        };
        // SAFETY: Releases the payload fetched above.
        unsafe { (xi.free_event_data)(self.dpy, cookie_ptr) };
        let pressed = match evtype {
            XI_RAW_BUTTON_PRESS => true,
            XI_RAW_BUTTON_RELEASE => false,
            _ => return,
        };
        let Some(button) = button_for_detail(detail) else {
            return;
        };
        let Some(sink) = POINTER_SINK.lock().ok().and_then(|slot| slot.clone()) else {
            return;
        };
        let (position, over_own_window) = self.pointer_context();
        sink(PointerButtonEvent {
            occurred_at: Instant::now(),
            button,
            pressed,
            position,
            over_own_window,
        });
    }
}

fn run(watch: &Watch) {
    loop {
        // SAFETY: An all-zero `XEvent` is a valid output buffer.
        let mut event: XEvent = unsafe { std::mem::zeroed() };
        // SAFETY: Blocks on this thread's own connection until the next event.
        unsafe {
            let _ = (watch.api.next_event)(watch.dpy, &mut event);
        }
        // SAFETY: `event_type` is the common leading field of every event.
        let event_type = unsafe { event.event_type };
        match event_type {
            PROPERTY_NOTIFY => {
                // SAFETY: The event is a `PropertyNotify`.
                let (window, atom) = unsafe { (event.property.window, event.property.atom) };
                if window == watch.root && atom == watch.active_atom {
                    watch.report_foreground();
                }
            }
            GENERIC_EVENT => {
                if let Some((xi, opcode)) = &watch.xi {
                    watch.report_raw_button(xi, *opcode, &mut event);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_button_numbers_map_to_buttons_and_wheel_is_ignored() {
        assert_eq!(button_for_detail(1), Some(PointerButton::Left));
        assert_eq!(button_for_detail(2), Some(PointerButton::Middle));
        assert_eq!(button_for_detail(3), Some(PointerButton::Right));
        assert_eq!(button_for_detail(8), Some(PointerButton::Back));
        assert_eq!(button_for_detail(9), Some(PointerButton::Forward));
        for wheel in 4..=7 {
            assert_eq!(button_for_detail(wheel), None);
        }
    }
}
