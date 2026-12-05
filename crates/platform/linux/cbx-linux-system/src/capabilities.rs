//! Linux desktop session capability classification, D-Bus Secret Service probe,
//! and minimal `dlopen` X11 / XTEST availability probing.

use std::path::Path;

use cbx_model::{ClipboardWatchMode, PlatformCapabilities, SecretStorePolicy};

/// Maps Linux D-Bus session-bus availability to the credential storage policy.
pub const fn linux_secret_store_policy(has_secret_service_bus: bool) -> SecretStorePolicy {
    if has_secret_service_bus {
        SecretStorePolicy::OsKeyring
    } else {
        SecretStorePolicy::LocalProtectedFileWithKeyringMigration
    }
}

/// Checks whether a D-Bus session bus socket is reachable for Linux Secret Service.
///
/// Inspects `DBUS_SESSION_BUS_ADDRESS` (`unix:path=...`, `unix:abstract=...`, `unix:runtime=yes`)
/// and falls back to `$XDG_RUNTIME_DIR/bus` when unset.
pub fn has_dbus_secret_service_bus_with<F>(
    dbus_addr: Option<&str>,
    xdg_runtime_dir: Option<&str>,
    mut path_exists: F,
) -> bool
where
    F: FnMut(&Path) -> bool,
{
    let check_xdg_bus = |xdg: Option<&str>, exists: &mut F| -> bool {
        xdg.map(str::trim)
            .filter(|dir| !dir.is_empty())
            .is_some_and(|dir| exists(&Path::new(dir).join("bus")))
    };

    let trimmed_addr = dbus_addr.map(str::trim).filter(|s| !s.is_empty());
    let Some(addr) = trimmed_addr else {
        return check_xdg_bus(xdg_runtime_dir, &mut path_exists);
    };

    for entry in addr.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(params) = entry.strip_prefix("unix:") {
            for param in params.split(',') {
                if let Some(sock_path) = param.strip_prefix("path=") {
                    if !sock_path.is_empty() && path_exists(Path::new(sock_path)) {
                        return true;
                    }
                } else if let Some(abstract_name) = param.strip_prefix("abstract=") {
                    if !abstract_name.is_empty() {
                        return true;
                    }
                } else if param == "runtime=yes" && check_xdg_bus(xdg_runtime_dir, &mut path_exists)
                {
                    return true;
                }
            }
        }
    }

    false
}

/// Probes live D-Bus session bus availability from environment variables and filesystem state.
pub fn probe_dbus_secret_service_bus() -> bool {
    let dbus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let xdg_runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
    has_dbus_secret_service_bus_with(dbus_addr.as_deref(), xdg_runtime_dir.as_deref(), |path| {
        path.exists()
    })
}

/// Detects whether Wayland environment variables indicate a Wayland desktop session.
pub fn is_wayland_env(has_wayland_display: bool, xdg_session_type: Option<&str>) -> bool {
    has_wayland_display
        || xdg_session_type
            .map(|s| s.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// Pure capability classifier distinguishing native X11, Wayland+XWayland, and pure Wayland.
pub const fn classify_linux_capabilities(
    is_wayland: bool,
    has_wayland_display: bool,
    has_x11_bridge: bool,
    has_xtest: bool,
    has_secret_service_bus: bool,
) -> PlatformCapabilities {
    let secret_policy = linux_secret_store_policy(has_secret_service_bus);
    if is_wayland {
        let watch_mode = if has_wayland_display {
            ClipboardWatchMode::WaylandDataControlEventStream
        } else {
            ClipboardWatchMode::Unavailable
        };
        PlatformCapabilities::linux_wayland(has_x11_bridge, watch_mode)
            .with_secret_store_policy(secret_policy)
    } else {
        let mut caps = PlatformCapabilities::linux_x11().with_secret_store_policy(secret_policy);
        caps.auto_paste = has_x11_bridge && has_xtest;
        caps.foreground_window_capture = has_x11_bridge;
        caps.confidential_marker_probe = has_x11_bridge;
        caps.global_hotkey_supported = has_x11_bridge;
        caps.native_drag_out = has_x11_bridge;
        caps.absolute_screen_coords = has_x11_bridge;
        caps
    }
}

#[cfg(target_os = "linux")]
mod x11_probe {
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr::null;

    const RTLD_LAZY: c_int = 1;
    const RTLD_LOCAL: c_int = 0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    /// Probes whether `libX11.so.6` can open the session display and whether `libXtst.so.6`
    /// exposes an active server-side XTEST extension.
    pub fn probe_x11_and_xtest(check_xtest: bool) -> (bool, bool) {
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
            return (false, false);
        }
        // SAFETY: Dynamically resolves minimal libX11 + optional libXtst symbols, opens a short
        // probe connection, queries XTEST if requested, and immediately closes the Display.
        unsafe {
            let x11 = dlopen(c"libX11.so.6".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
            if x11.is_null() {
                return (false, false);
            }
            let open_sym = dlsym(x11, c"XOpenDisplay".as_ptr());
            let close_sym = dlsym(x11, c"XCloseDisplay".as_ptr());
            if open_sym.is_null() || close_sym.is_null() {
                return (false, false);
            }
            let open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void =
                std::mem::transmute(open_sym);
            let close_display: unsafe extern "C" fn(*mut c_void) -> c_int =
                std::mem::transmute(close_sym);

            let dpy = open_display(null());
            if dpy.is_null() {
                return (false, false);
            }

            let mut xtest_ok = false;
            if check_xtest {
                let xtst = dlopen(c"libXtst.so.6".as_ptr(), RTLD_LAZY | RTLD_LOCAL);
                if !xtst.is_null() {
                    let q_sym = dlsym(xtst, c"XTestQueryExtension".as_ptr());
                    let fk_sym = dlsym(xtst, c"XTestFakeKeyEvent".as_ptr());
                    if !q_sym.is_null() && !fk_sym.is_null() {
                        let query_ext: unsafe extern "C" fn(
                            *mut c_void,
                            *mut c_int,
                            *mut c_int,
                            *mut c_int,
                            *mut c_int,
                        ) -> c_int = std::mem::transmute(q_sym);
                        let mut ev_base = 0;
                        let mut err_base = 0;
                        let mut major = 0;
                        let mut minor = 0;
                        xtest_ok =
                            query_ext(dpy, &mut ev_base, &mut err_base, &mut major, &mut minor)
                                != 0;
                    }
                }
            }

            let _ = close_display(dpy);
            (true, xtest_ok)
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod x11_probe {
    pub fn probe_x11_and_xtest(_check_xtest: bool) -> (bool, bool) {
        let has_display = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        (has_display, false)
    }
}

/// Detects active Linux display session capabilities from environment and live X11/D-Bus probes.
pub fn detect_linux_session_capabilities() -> PlatformCapabilities {
    let has_wayland_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    let xdg_session_type = std::env::var("XDG_SESSION_TYPE").ok();
    let is_wayland = is_wayland_env(has_wayland_display, xdg_session_type.as_deref());
    let (has_x11_bridge, has_xtest) = x11_probe::probe_x11_and_xtest(!is_wayland);
    let has_secret_bus = probe_dbus_secret_service_bus();
    classify_linux_capabilities(
        is_wayland,
        has_wayland_display,
        has_x11_bridge,
        has_xtest,
        has_secret_bus,
    )
}
