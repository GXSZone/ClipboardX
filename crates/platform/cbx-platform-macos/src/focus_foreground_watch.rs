//! Foreground-application change events through `NSWorkspaceDidActivateApplicationNotification`.
//! AppKit posts the notification on the main thread; the observer object is registered once and
//! forwards to the current sink, if any.

use std::ffi::c_void;
use std::sync::Mutex;
use std::time::Instant;

use cbx_domain::ForegroundWindowToken;
use cbx_platform_shared::{ForegroundChange, ForegroundChangeSink};

use crate::ffi::objc::{
    AutoreleasePool, class_addMethod, cls, msg_i32_0, msg_ptr0, msg_void0, objc_allocateClassPair,
    objc_registerClassPair, rust_to_nsstring, sel,
};

static SINK: Mutex<Option<ForegroundChangeSink>> = Mutex::new(None);
/// The registered observer instance (kept alive for the process lifetime once installed).
static OBSERVER: Mutex<Option<usize>> = Mutex::new(None);

/// Installs, replaces or removes the foreground-change sink.
pub(super) fn watch(sink: Option<ForegroundChangeSink>) -> bool {
    let start = sink.is_some();
    if let Ok(mut slot) = SINK.lock() {
        *slot = sink;
    }
    if !start {
        return true;
    }
    let Ok(mut obs) = OBSERVER.lock() else {
        return false;
    };
    if obs.is_some() {
        return true;
    }
    let registered = register_observer();
    if registered != 0 {
        *obs = Some(registered);
        true
    } else {
        if let Ok(mut slot) = SINK.lock() {
            *slot = None;
        }
        false
    }
}

fn frontmost_pid() -> Option<i32> {
    // SAFETY: Read-only `[NSWorkspace sharedWorkspace].frontmostApplication.processIdentifier`.
    unsafe {
        let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
        let app = msg_ptr0(ws, sel(c"frontmostApplication"));
        if app.is_null() {
            return None;
        }
        let pid = msg_i32_0(app, sel(c"processIdentifier"));
        (pid > 0).then_some(pid)
    }
}

extern "C" fn on_application_activated(_this: *mut c_void, _cmd: *mut c_void, _note: *mut c_void) {
    let Some(sink) = SINK.lock().ok().and_then(|slot| slot.clone()) else {
        return;
    };
    let _pool = AutoreleasePool::new();
    let pid = frontmost_pid();
    let own_process = pid.is_some_and(|pid| pid as u32 == std::process::id());
    sink(ForegroundChange {
        occurred_at: Instant::now(),
        window: pid.map(|pid| ForegroundWindowToken(pid as isize)),
        own_process,
    });
}

/// Registers an `NSObject` subclass instance with the workspace notification center; returns the
/// observer pointer, or `0` when registration failed.
fn register_observer() -> usize {
    let _pool = AutoreleasePool::new();
    // SAFETY: Defines and instantiates a one-method observer class, then adds it to the shared
    // workspace notification center; on failure any allocated observer is released.
    unsafe {
        let mut class = objc_allocateClassPair(
            cls(c"NSObject"),
            c"ClipboardXForegroundObserver".as_ptr(),
            0,
        );
        if class.is_null() {
            class = cls(c"ClipboardXForegroundObserver");
        } else {
            let added = class_addMethod(
                class,
                sel(c"cbxApplicationActivated:"),
                on_application_activated as *const c_void,
                c"v@:@".as_ptr(),
            );
            objc_registerClassPair(class);
            if !added.into_bool() {
                return 0;
            }
        }
        if class.is_null() {
            return 0;
        }
        let observer = msg_ptr0(msg_ptr0(class, sel(c"alloc")), sel(c"init"));
        if observer.is_null() {
            return 0;
        }
        let Some(name) = rust_to_nsstring("NSWorkspaceDidActivateApplicationNotification") else {
            msg_void0(observer, sel(c"release"));
            return 0;
        };
        let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
        let center = msg_ptr0(ws, sel(c"notificationCenter"));
        if center.is_null() {
            msg_void0(observer, sel(c"release"));
            return 0;
        }
        crate::ffi::objc::msg_void4_ptr(
            center,
            sel(c"addObserver:selector:name:object:"),
            observer,
            sel(c"cbxApplicationActivated:"),
            name,
            std::ptr::null_mut(),
        );
        observer as usize
    }
}
