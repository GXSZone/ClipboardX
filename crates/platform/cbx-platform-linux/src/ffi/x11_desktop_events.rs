//! X11 desktop events on one dedicated connection and thread: `_NET_ACTIVE_WINDOW` property changes
//! on the root window (foreground switches) and XInput2 raw button events (desktop-wide pointer
//! presses and releases, delivered without grabbing the pointer). `libXi.so.6` is loaded
//! dynamically; without it only foreground events are reported.

use std::ffi::{c_char, c_int, c_uchar, c_uint, c_ulong, c_void};
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use cbx_domain::ForegroundWindowToken;
use cbx_platform_shared::{
    ForegroundChange, ForegroundChangeSink, FullscreenChange, FullscreenChangeSink,
    NativeWindowHandle, PointerButton, PointerButtonEvent, PointerButtonSink, PointerMotionSink,
    global_window_roles,
};

use super::x11::{X11Api, XEvent, close_x11_display, load_x11_api, open_x11_display};

const RTLD_LAZY: c_int = 1;
const PROPERTY_CHANGE_MASK: i64 = 1 << 22;
const PROPERTY_NOTIFY: c_int = 28;
const GENERIC_EVENT: c_int = 35;
const XA_ATOM: c_ulong = 4;
const XA_WINDOW: c_ulong = 33;
const XA_CARDINAL: c_ulong = 6;
const XI_ALL_MASTER_DEVICES: c_int = 1;
const XI_RAW_KEY_RELEASE: c_int = 14;
const XI_RAW_BUTTON_PRESS: c_int = 15;
const XI_RAW_BUTTON_RELEASE: c_int = 16;
const XI_RAW_MOTION: c_int = 17;
const POLLIN: i16 = 0x0001;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;
const O_NONBLOCK: c_int = 0x800;
/// How far below the root's child under the pointer to look for a window of this process.
const OWN_WINDOW_SEARCH_DEPTH: usize = 4;

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn close(fd: c_int) -> c_int;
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

struct EventLoopHandle {
    raw_buttons: bool,
    wake_wr: c_int,
}

static FOREGROUND_SINK: Mutex<Option<ForegroundChangeSink>> = Mutex::new(None);
static FULLSCREEN_SINK: Mutex<Option<FullscreenChangeSink>> = Mutex::new(None);
static POINTER_SINK: Mutex<Option<PointerButtonSink>> = Mutex::new(None);
static MOTION_SINK: Mutex<Option<PointerMotionSink>> = Mutex::new(None);
static RAW_KEY_RELEASE_SINK: Mutex<Option<Arc<dyn Fn() + Send + Sync + 'static>>> =
    Mutex::new(None);
/// Active event thread handle; cleared if the X11 connection drops so later calls can restart.
static EVENT_LOOP: Mutex<Option<EventLoopHandle>> = Mutex::new(None);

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

fn wake_event_loop(wake_wr: c_int) {
    let byte = 1u8;
    // SAFETY: `wake_wr` is a non-blocking pipe write end owned by the active event loop.
    unsafe {
        let _ = write(wake_wr, (&byte as *const u8).cast::<c_void>(), 1);
    }
}

fn create_nonblocking_pipe() -> Option<(c_int, c_int)> {
    let mut fds = [-1 as c_int; 2];
    // SAFETY: `fds` is a valid 2-element output array for `pipe(2)`.
    if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
        return None;
    }
    for fd in fds {
        // SAFETY: `fd` is an open pipe descriptor created above.
        unsafe {
            let flags = fcntl(fd, F_GETFL);
            if flags >= 0 {
                let _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK);
            }
        }
    }
    Some((fds[0], fds[1]))
}

/// Installs, replaces or removes the foreground-change sink.
pub(crate) fn watch_foreground(sink: Option<ForegroundChangeSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = FOREGROUND_SINK.lock() {
        *slot = sink;
    }
    !start || ensure_started().is_some()
}

/// Installs, replaces or removes the fullscreen-change sink (`_NET_WM_STATE_FULLSCREEN` on the
/// active window, including same-window F11 toggles).
pub(crate) fn watch_fullscreen(sink: Option<FullscreenChangeSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = FULLSCREEN_SINK.lock() {
        *slot = sink;
    }
    if let Some((_, wake_wr)) = ensure_started() {
        wake_event_loop(wake_wr);
        true
    } else {
        !start
    }
}

/// Installs, replaces or removes the on-demand XInput2 raw pointer-motion sink.
pub(crate) fn watch_pointer_motion(sink: Option<PointerMotionSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = MOTION_SINK.lock() {
        *slot = sink;
    }
    if let Some((raw_buttons, wake_wr)) = ensure_started() {
        wake_event_loop(wake_wr);
        !start || raw_buttons
    } else {
        !start
    }
}

/// Installs, replaces or removes the on-demand XInput2 raw key-release sink.
pub(crate) fn watch_raw_key_release(sink: Option<Arc<dyn Fn() + Send + Sync + 'static>>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = RAW_KEY_RELEASE_SINK.lock() {
        *slot = sink;
    }
    if let Some((raw_buttons, wake_wr)) = ensure_started() {
        wake_event_loop(wake_wr);
        !start || raw_buttons
    } else {
        !start
    }
}

/// Installs, replaces or removes the pointer-button sink.
pub(crate) fn watch_pointer(sink: Option<PointerButtonSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = POINTER_SINK.lock() {
        *slot = sink;
    }
    if start {
        if let Some((raw_buttons, wake_wr)) = ensure_started() {
            if raw_buttons {
                wake_event_loop(wake_wr);
            }
            return raw_buttons;
        }
        return false;
    }
    if let Ok(guard) = EVENT_LOOP.lock()
        && let Some(handle) = guard.as_ref()
    {
        wake_event_loop(handle.wake_wr);
    }
    true
}

/// Ensures the event thread is running; returns `(raw_buttons_supported, wake_wr)` when active.
fn ensure_started() -> Option<(bool, c_int)> {
    let mut guard = EVENT_LOOP.lock().ok()?;
    if let Some(handle) = guard.as_ref() {
        return Some((handle.raw_buttons, handle.wake_wr));
    }
    let handle = start_event_thread()?;
    let res = (handle.raw_buttons, handle.wake_wr);
    *guard = Some(handle);
    Some(res)
}

struct Watch {
    api: &'static X11Api,
    xi: Option<(XiApi, c_int)>,
    dpy: *mut c_void,
    root: c_ulong,
    active_atom: c_ulong,
    pid_atom: c_ulong,
    wm_state_atom: c_ulong,
    wm_fullscreen_atom: c_ulong,
    wake_rd: c_int,
    wake_wr: c_int,
}

// SAFETY: The connection is used only by the event thread after it is moved there.
unsafe impl Send for Watch {}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(mut guard) = EVENT_LOOP.lock()
            && guard.as_ref().is_some_and(|h| h.wake_wr == self.wake_wr)
        {
            *guard = None;
        }
        // SAFETY: `self.dpy` and the pipe descriptors are exclusively owned by this `Watch`.
        unsafe {
            close_x11_display(self.api, self.dpy);
            let _ = close(self.wake_rd);
            let _ = close(self.wake_wr);
        }
    }
}

fn start_event_thread() -> Option<EventLoopHandle> {
    let api = load_x11_api()?;
    let dpy = open_x11_display(api);
    if dpy.is_null() {
        return None;
    }
    let Some((wake_rd, wake_wr)) = create_nonblocking_pipe() else {
        // SAFETY: `dpy` was opened above and is not shared with any other thread.
        unsafe { close_x11_display(api, dpy) };
        return None;
    };
    // SAFETY: `dpy` is a fresh connection owned by this watch.
    let (root, active_atom, pid_atom, wm_state_atom, wm_fullscreen_atom) = unsafe {
        (
            (api.default_root_window)(dpy),
            (api.intern_atom)(dpy, c"_NET_ACTIVE_WINDOW".as_ptr(), 0),
            (api.intern_atom)(dpy, c"_NET_WM_PID".as_ptr(), 0),
            (api.intern_atom)(dpy, c"_NET_WM_STATE".as_ptr(), 0),
            (api.intern_atom)(dpy, c"_NET_WM_STATE_FULLSCREEN".as_ptr(), 0),
        )
    };
    // SAFETY: Subscribes this connection to root property changes.
    unsafe {
        let _ = (api.select_input)(dpy, root, PROPERTY_CHANGE_MASK as _);
    }
    let initial_pointer = POINTER_SINK.lock().ok().is_some_and(|s| s.is_some());
    let initial_key_release = RAW_KEY_RELEASE_SINK
        .lock()
        .ok()
        .is_some_and(|s| s.is_some());
    let initial_motion = MOTION_SINK.lock().ok().is_some_and(|s| s.is_some());
    let xi = load_xi_api().and_then(|xi| {
        probe_xi_opcode(&xi, dpy).map(|op| {
            if initial_pointer || initial_key_release || initial_motion {
                set_xi_raw_mask(
                    &xi,
                    dpy,
                    root,
                    initial_pointer,
                    initial_key_release,
                    initial_motion,
                );
            }
            (xi, op)
        })
    });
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
        wm_state_atom,
        wm_fullscreen_atom,
        wake_rd,
        wake_wr,
    };
    match thread::Builder::new()
        .name("clipboardx-x11-desktop-events".to_owned())
        .spawn(move || run(watch, initial_pointer, initial_key_release, initial_motion))
    {
        Ok(_) => Some(EventLoopHandle {
            raw_buttons,
            wake_wr,
        }),
        Err(err) => {
            tracing::warn!(error = %err, "X11 desktop events are unavailable");
            None
        }
    }
}

/// Probes XInput2 availability on `dpy` and returns the extension opcode.
fn probe_xi_opcode(xi: &XiApi, dpy: *mut c_void) -> Option<c_int> {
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
    available.then_some(opcode)
}

/// Subscribes to or unsubscribes from XInput2 raw button, key-release, and motion events.
fn set_xi_raw_mask(
    xi: &XiApi,
    dpy: *mut c_void,
    root: c_ulong,
    buttons: bool,
    key_release: bool,
    motion: bool,
) {
    let mut bits = [0u8; 3];
    if buttons {
        for evtype in [XI_RAW_BUTTON_PRESS, XI_RAW_BUTTON_RELEASE] {
            let bit = evtype as usize;
            bits[bit / 8] |= 1 << (bit % 8);
        }
    }
    if key_release {
        let bit = XI_RAW_KEY_RELEASE as usize;
        bits[bit / 8] |= 1 << (bit % 8);
    }
    if motion {
        let bit = XI_RAW_MOTION as usize;
        bits[bit / 8] |= 1 << (bit % 8);
    }
    let mut mask = XiEventMask {
        deviceid: XI_ALL_MASTER_DEVICES,
        mask_len: bits.len() as c_int,
        mask: bits.as_mut_ptr(),
    };
    // SAFETY: `mask` points at `bits`, alive for the call.
    unsafe {
        let _ = (xi.select_events)(dpy, root, &mut mask, 1);
    }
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
            let value = (ok && actual == kind && items >= 1 && format == 32 && !data.is_null())
                .then(|| std::ptr::read_unaligned(data.cast::<c_ulong>()));
            if !data.is_null() {
                let _ = (self.api.free)(data.cast());
            }
            value
        }
    }

    fn window_is_own(&self, window: c_ulong) -> bool {
        let Some(handle) = x11_window_handle(window) else {
            return false;
        };
        if global_window_roles().role_of(handle.raw_token()).is_some() {
            return true;
        }
        self.window_property(window, self.pid_atom, XA_CARDINAL)
            .is_some_and(|pid| pid as u32 == std::process::id())
    }

    fn window_has_fullscreen_atom(&self, window: c_ulong) -> bool {
        if window == 0 || self.wm_state_atom == 0 || self.wm_fullscreen_atom == 0 {
            return false;
        }
        let (mut actual, mut format, mut items, mut after) = (0, 0, 0, 0);
        let mut data: *mut c_uchar = null_mut();
        // SAFETY: Reads up to 64 `_NET_WM_STATE` atoms and frees `data` with `XFree`.
        unsafe {
            let ok = (self.api.get_window_property)(
                self.dpy,
                window,
                self.wm_state_atom,
                0,
                64,
                0,
                XA_ATOM,
                &mut actual,
                &mut format,
                &mut items,
                &mut after,
                &mut data,
            ) == 0;
            let mut found = false;
            if ok && actual == XA_ATOM && format == 32 && !data.is_null() {
                let slice = std::slice::from_raw_parts(data.cast::<c_ulong>(), items as usize);
                found = slice.contains(&self.wm_fullscreen_atom);
            }
            if !data.is_null() {
                let _ = (self.api.free)(data.cast());
            }
            found
        }
    }

    fn sync_fullscreen_tracking(&self, tracked_win: &mut c_ulong, last_fs: &mut Option<bool>) {
        let Some(sink) = FULLSCREEN_SINK.lock().ok().and_then(|slot| slot.clone()) else {
            *tracked_win = 0;
            *last_fs = None;
            return;
        };
        let active = self
            .window_property(self.root, self.active_atom, XA_WINDOW)
            .unwrap_or(0);
        if active != *tracked_win {
            *tracked_win = active;
            if active != 0 && active != self.root {
                // SAFETY: Subscribes to `_NET_WM_STATE` property notifications on the active window.
                unsafe {
                    let _ = (self.api.select_input)(self.dpy, active, PROPERTY_CHANGE_MASK as _);
                    let _ = (self.api.flush)(self.dpy);
                }
            }
        }
        let fullscreen =
            active != 0 && !self.window_is_own(active) && self.window_has_fullscreen_atom(active);
        if *last_fs != Some(fullscreen) {
            *last_fs = Some(fullscreen);
            sink(FullscreenChange {
                occurred_at: Instant::now(),
                fullscreen,
            });
        }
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
        // SAFETY: Only inspect `XIRawEvent` fields when `evtype` is a raw button event and
        // `cookie.data` is non-null; always free the fetched cookie payload afterwards.
        let (evtype, detail) = unsafe {
            let cookie = *cookie_ptr;
            let detail = if matches!(cookie.evtype, XI_RAW_BUTTON_PRESS | XI_RAW_BUTTON_RELEASE)
                && !cookie.data.is_null()
            {
                std::ptr::read_unaligned(cookie.data.cast::<XiRawEventHead>()).detail
            } else {
                0
            };
            (cookie.evtype, detail)
        };
        // SAFETY: Releases the payload fetched above.
        unsafe { (xi.free_event_data)(self.dpy, cookie_ptr) };
        if evtype == XI_RAW_KEY_RELEASE {
            if let Some(sink) = RAW_KEY_RELEASE_SINK
                .lock()
                .ok()
                .and_then(|slot| slot.clone())
            {
                sink();
            }
            return;
        }
        if evtype == XI_RAW_MOTION {
            if let Some(sink) = MOTION_SINK.lock().ok().and_then(|slot| slot.clone()) {
                let (position, _) = self.pointer_context();
                sink(position);
            }
            return;
        }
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

fn drain_wake_pipe(fd: c_int) {
    let mut buf = [0u8; 64];
    loop {
        // SAFETY: `fd` is a non-blocking pipe read end.
        let n = unsafe { read(fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
        if n <= 0 {
            break;
        }
    }
}

fn run(
    watch: Watch,
    mut raw_buttons_armed: bool,
    mut raw_key_release_armed: bool,
    mut raw_motion_armed: bool,
) {
    // SAFETY: `watch.dpy` is owned exclusively by this thread.
    let x11_fd = unsafe { (watch.api.connection_number)(watch.dpy) };
    if x11_fd < 0 {
        return;
    }
    let mut tracked_active_win: c_ulong = 0;
    let mut last_fullscreen: Option<bool> = None;
    watch.sync_fullscreen_tracking(&mut tracked_active_win, &mut last_fullscreen);
    loop {
        // Drain every event already buffered in Xlib before blocking in `poll(2)`.
        loop {
            // SAFETY: `watch.dpy` is live and exclusively accessed by this thread.
            let pending = unsafe { (watch.api.pending)(watch.dpy) };
            if pending <= 0 {
                break;
            }
            // SAFETY: An all-zero `XEvent` is a valid output buffer.
            let mut event: XEvent = unsafe { std::mem::zeroed() };
            // SAFETY: `XPending > 0` ensures an event is ready on this connection.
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
                        watch.sync_fullscreen_tracking(
                            &mut tracked_active_win,
                            &mut last_fullscreen,
                        );
                    } else if window == tracked_active_win && atom == watch.wm_state_atom {
                        watch.sync_fullscreen_tracking(
                            &mut tracked_active_win,
                            &mut last_fullscreen,
                        );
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

        let mut fds = [
            PollFd {
                fd: x11_fd,
                events: POLLIN,
                revents: 0,
            },
            PollFd {
                fd: watch.wake_rd,
                events: POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` points to a valid 2-element `pollfd` array.
        let rc = unsafe { poll(fds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if (fds[0].revents & (POLLERR | POLLHUP | POLLNVAL)) != 0 {
            tracing::warn!("X11 desktop events connection closed; exiting watcher thread");
            break;
        }
        if (fds[1].revents & POLLIN) != 0 {
            drain_wake_pipe(watch.wake_rd);
            watch.sync_fullscreen_tracking(&mut tracked_active_win, &mut last_fullscreen);
            let want_buttons = POINTER_SINK.lock().ok().is_some_and(|s| s.is_some());
            let want_key_release = RAW_KEY_RELEASE_SINK
                .lock()
                .ok()
                .is_some_and(|s| s.is_some());
            let want_motion = MOTION_SINK.lock().ok().is_some_and(|s| s.is_some());
            if (want_buttons != raw_buttons_armed
                || want_key_release != raw_key_release_armed
                || want_motion != raw_motion_armed)
                && let Some((xi, _)) = &watch.xi
            {
                set_xi_raw_mask(
                    xi,
                    watch.dpy,
                    watch.root,
                    want_buttons,
                    want_key_release,
                    want_motion,
                );
                // SAFETY: Pushes updated XInput2 subscription mask to the X server.
                unsafe {
                    let _ = (watch.api.flush)(watch.dpy);
                }
                raw_buttons_armed = want_buttons;
                raw_key_release_armed = want_key_release;
                raw_motion_armed = want_motion;
            }
        }
    }
}

/// Converts a raw X11 `Window` ID into a [`NativeWindowHandle`] only when it is non-zero and fits
/// in the 32-bit XID wire range, preventing high-bit truncation false positives on 64-bit `c_ulong`.
fn x11_window_handle(window: c_ulong) -> Option<NativeWindowHandle> {
    u32::try_from(window)
        .ok()
        .and_then(NativeWindowHandle::from_x11_window)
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

    #[test]
    fn property_x11_window_handle_roundtrips_valid_xids_and_rejects_out_of_range() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_u64 = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };

        assert_eq!(x11_window_handle(0), None);
        for xid in [1u32, 0x0000_002A, 0x0420_0007, u32::MAX] {
            let handle = x11_window_handle(c_ulong::from(xid));
            assert_eq!(handle, NativeWindowHandle::from_x11_window(xid));
            assert_eq!(
                handle.map(NativeWindowHandle::raw_token),
                Some(xid as usize)
            );
        }

        for _ in 0..256 {
            let raw = next_u64();
            let low32 = (raw as u32).max(1);
            let valid = x11_window_handle(c_ulong::from(low32));
            assert_eq!(
                valid.map(NativeWindowHandle::raw_token),
                Some(low32 as usize)
            );

            #[cfg(target_pointer_width = "64")]
            {
                let high = ((raw >> 32).max(1)) << 32;
                let overflowed = (high | u64::from(low32)) as c_ulong;
                assert_eq!(x11_window_handle(overflowed), None);
            }
        }
    }

    #[test]
    fn counterexample_x11_window_handle_rejects_zero_and_truncated_high_bits() {
        assert_eq!(x11_window_handle(0), None);
        let registered = NativeWindowHandle::from_x11_window(0x0400_0010);
        assert_eq!(x11_window_handle(0x0400_0010), registered);

        #[cfg(target_pointer_width = "64")]
        {
            let spoofing_high_bits: c_ulong = (1u64 << 32) | 0x0400_0010;
            assert_eq!(x11_window_handle(spoofing_high_bits), None);
        }
    }
}
