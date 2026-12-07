//! Minimal dynamic `libX11.so.6` / `libXtst.so.6` capability probe and `renameat2` FFI helpers.

use std::ffi::{CString, c_char, c_int, c_uint, c_ulong, c_void};
use std::io;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::{Once, OnceLock};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;

type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

unsafe extern "C" fn x11_ignore_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

type XTestQueryExtensionFn =
    unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> c_int;
type XTestFakeKeyEventFn = unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int;

struct ProbeX11Api {
    init_threads: unsafe extern "C" fn() -> c_int,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
    xtest_query_extension: Option<XTestQueryExtensionFn>,
    has_xtest_fake_key: bool,
}

// SAFETY: Resolved dynamic library function pointers remain valid for the process lifetime.
unsafe impl Send for ProbeX11Api {}
// SAFETY: Function pointers are immutable after initialization.
unsafe impl Sync for ProbeX11Api {}

static PROBE_API: OnceLock<Option<ProbeX11Api>> = OnceLock::new();
static X11_THREADS_INIT: Once = Once::new();

fn ensure_x11_threads_initialized(api: &ProbeX11Api) {
    X11_THREADS_INIT.call_once(|| {
        // SAFETY: `XInitThreads` is idempotent in libX11 and must run before any `XOpenDisplay`.
        unsafe {
            let _ = (api.init_threads)();
        }
    });
}

fn load_probe_api() -> Option<&'static ProbeX11Api> {
    PROBE_API
        .get_or_init(|| {
            // SAFETY: Dynamically loads `libX11.so.6` and optional `libXtst.so.6` symbols once.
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
                let (xtest_query_extension, has_xtest_fake_key) = if !xtst.is_null() {
                    let q = dlsym(xtst, c"XTestQueryExtension".as_ptr());
                    let fk = dlsym(xtst, c"XTestFakeKeyEvent".as_ptr());
                    if !q.is_null() && !fk.is_null() {
                        let _ = std::mem::transmute::<*mut c_void, XTestFakeKeyEventFn>(fk);
                        (
                            Some(std::mem::transmute::<*mut c_void, XTestQueryExtensionFn>(q)),
                            true,
                        )
                    } else {
                        (None, false)
                    }
                } else {
                    (None, false)
                };

                let api = ProbeX11Api {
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
                    xtest_query_extension,
                    has_xtest_fake_key,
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

/// Probes whether `$DISPLAY` connects to a live X11 server and (when `check_xtest` is `true`)
/// whether `libXtst.so.6` + the server-side `XTEST` extension are available.
pub(crate) fn probe_x11_and_xtest(check_xtest: bool) -> (bool, bool) {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return (false, false);
    }
    let Some(api) = load_probe_api() else {
        return (false, false);
    };
    ensure_x11_threads_initialized(api);
    // SAFETY: `XInitThreads` has been called above; opens a transient Display to verify
    // X11 connectivity and optional XTEST extension presence, then immediately closes it.
    unsafe {
        let dpy = (api.open_display)(null());
        if dpy.is_null() {
            return (false, false);
        }
        let has_xtest = if check_xtest && api.has_xtest_fake_key {
            if let Some(query_ext) = api.xtest_query_extension {
                let mut ev_base: c_int = 0;
                let mut err_base: c_int = 0;
                let mut major: c_int = 0;
                let mut minor: c_int = 0;
                query_ext(dpy, &mut ev_base, &mut err_base, &mut major, &mut minor) != 0
            } else {
                false
            }
        } else {
            false
        };
        let _ = (api.close_display)(dpy);
        (true, has_xtest)
    }
}

/// Attempts a kernel-atomic directory swap via `renameat2(..., RENAME_EXCHANGE)`.
pub(crate) fn try_renameat2_exchange(a: &Path, b: &Path) -> io::Result<bool> {
    const AT_FDCWD: c_int = -100;
    const RENAME_EXCHANGE: c_uint = 2;

    type RenameAt2Fn =
        unsafe extern "C" fn(c_int, *const c_char, c_int, *const c_char, c_uint) -> c_int;
    static RENAMEAT2: OnceLock<Option<RenameAt2Fn>> = OnceLock::new();

    let Some(renameat2_fn) = *RENAMEAT2.get_or_init(|| {
        // SAFETY: Resolves optional `renameat2` symbol from `RTLD_DEFAULT` (`NULL`).
        unsafe {
            let sym = dlsym(null_mut(), c"renameat2".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut c_void, RenameAt2Fn>(sym))
            }
        }
    }) else {
        return Ok(false);
    };

    let Ok(a_cstr) = CString::new(a.as_os_str().as_encoded_bytes()) else {
        return Ok(false);
    };
    let Ok(b_cstr) = CString::new(b.as_os_str().as_encoded_bytes()) else {
        return Ok(false);
    };

    // SAFETY: `a_cstr` and `b_cstr` are valid NUL-terminated path strings.
    let rc = unsafe {
        renameat2_fn(
            AT_FDCWD,
            a_cstr.as_ptr(),
            AT_FDCWD,
            b_cstr.as_ptr(),
            RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        return Ok(true);
    }

    let err = io::Error::last_os_error();
    match err.kind() {
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => Ok(false),
        _ if matches!(err.raw_os_error(), Some(22 | 38 | 95)) => Ok(false),
        _ => Err(err),
    }
}
