//! macOS `NSWorkspace` power-wake and session-unlock notification observer.

#[cfg(target_os = "macos")]
mod imp {
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::ptr::null_mut;
    use std::sync::{Arc, Mutex, OnceLock};

    use cbx_model::{PlatformError, PowerEvent};
    use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard};

    #[cfg_attr(target_vendor = "apple", link(name = "AppKit", kind = "framework"))]
    unsafe extern "C" {}

    #[cfg_attr(target_vendor = "apple", link(name = "Foundation", kind = "framework"))]
    unsafe extern "C" {}

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_allocateClassPair(
            superclass: *mut c_void,
            name: *const c_char,
            extra_bytes: usize,
        ) -> *mut c_void;
        fn objc_registerClassPair(cls: *mut c_void);
        fn class_addMethod(
            cls: *mut c_void,
            name: *mut c_void,
            imp: *const c_void,
            types: *const c_char,
        ) -> bool;
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
        fn objc_msgSend();
    }

    struct AutoreleasePool(*mut c_void);

    impl AutoreleasePool {
        fn new() -> Self {
            // SAFETY: Pairs `objc_autoreleasePoolPush` with `objc_autoreleasePoolPop` on drop.
            Self(unsafe { objc_autoreleasePoolPush() })
        }
    }

    impl Drop for AutoreleasePool {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Releases the pool created in `AutoreleasePool::new`.
                unsafe {
                    objc_autoreleasePoolPop(self.0);
                }
                self.0 = null_mut();
            }
        }
    }

    unsafe fn cls(name: &CStr) -> *mut c_void {
        // SAFETY: `name` is a guaranteed NUL-terminated CStr literal.
        unsafe { objc_getClass(name.as_ptr()) }
    }

    unsafe fn sel(name: &CStr) -> *mut c_void {
        // SAFETY: `name` is a guaranteed NUL-terminated CStr literal.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    unsafe fn msg_ptr0(obj: *mut c_void, s: *mut c_void) -> *mut c_void {
        if obj.is_null() {
            return null_mut();
        }
        // SAFETY: Non-variadic `(id, SEL) -> id` Objective-C message send.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees matching ObjC selector signature.
        unsafe { f(obj, s) }
    }

    unsafe fn msg_ptr1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) -> *mut c_void {
        if obj.is_null() {
            return null_mut();
        }
        // SAFETY: Non-variadic `(id, SEL, id) -> id` Objective-C message send.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees matching ObjC selector signature.
        unsafe { f(obj, s, a1) }
    }

    unsafe fn msg_void0(obj: *mut c_void, s: *mut c_void) {
        if obj.is_null() {
            return;
        }
        // SAFETY: Non-variadic `(id, SEL) -> void` Objective-C message send.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees matching ObjC selector signature.
        unsafe { f(obj, s) };
    }

    unsafe fn msg_void1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) {
        if obj.is_null() {
            return;
        }
        // SAFETY: Non-variadic `(id, SEL, id) -> void` Objective-C message send.
        let f: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) =
            unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees matching ObjC selector signature.
        unsafe { f(obj, s, a1) };
    }

    unsafe fn msg_void4_ptr(
        obj: *mut c_void,
        s: *mut c_void,
        a1: *mut c_void,
        a2: *mut c_void,
        a3: *mut c_void,
        a4: *mut c_void,
    ) {
        if obj.is_null() {
            return;
        }
        // SAFETY: Non-variadic `(id, SEL, id, SEL, id, id) -> void` Objective-C message send.
        let f: unsafe extern "C" fn(
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            *mut c_void,
        ) = unsafe { std::mem::transmute(objc_msgSend as *const c_void) };
        // SAFETY: Caller guarantees matching ObjC selector signature.
        unsafe { f(obj, s, a1, a2, a3, a4) };
    }

    unsafe fn nsstring_from_str(text: &str) -> *mut c_void {
        let Ok(cstr) = CString::new(text.replace('\0', "")) else {
            return null_mut();
        };
        // SAFETY: Creates an autoreleased `NSString` from valid UTF-8 C string.
        unsafe {
            msg_ptr1_ptr(
                cls(c"NSString"),
                sel(c"stringWithUTF8String:"),
                cstr.as_ptr().cast_mut().cast(),
            )
        }
    }

    type PowerCallbackMap = Mutex<HashMap<usize, Arc<dyn Fn(PowerEvent) + Send + Sync>>>;

    static POWER_CALLBACKS: OnceLock<PowerCallbackMap> = OnceLock::new();

    fn power_registry() -> &'static PowerCallbackMap {
        POWER_CALLBACKS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn dispatch(this: *mut c_void, event: PowerEvent) {
        let key = this as usize;
        let cb = power_registry()
            .lock()
            .ok()
            .and_then(|map| map.get(&key).cloned());
        if let Some(callback) = cb {
            callback(event);
        }
    }

    unsafe extern "C" fn on_system_wake(
        this: *mut c_void,
        _cmd: *mut c_void,
        _notification: *mut c_void,
    ) {
        dispatch(this, PowerEvent::SystemResumed);
    }

    unsafe extern "C" fn on_session_active(
        this: *mut c_void,
        _cmd: *mut c_void,
        _notification: *mut c_void,
    ) {
        dispatch(this, PowerEvent::SessionUnlocked);
    }

    fn power_observer_class() -> *mut c_void {
        static CLASS_ADDR: OnceLock<usize> = OnceLock::new();
        let addr = *CLASS_ADDR.get_or_init(|| {
            // SAFETY: Dynamically registers a process-lifetime `NSObject` observer subclass once.
            unsafe {
                let existing = cls(c"ClipboardXPowerObserver");
                if !existing.is_null() {
                    return existing as usize;
                }
                let nsobject = cls(c"NSObject");
                if nsobject.is_null() {
                    return 0;
                }
                let pair = objc_allocateClassPair(nsobject, c"ClipboardXPowerObserver".as_ptr(), 0);
                if pair.is_null() {
                    return 0;
                }
                let _ = class_addMethod(
                    pair,
                    sel(c"onSystemWake:"),
                    on_system_wake as *const c_void,
                    c"v@:@".as_ptr(),
                );
                let _ = class_addMethod(
                    pair,
                    sel(c"onSessionActive:"),
                    on_session_active as *const c_void,
                    c"v@:@".as_ptr(),
                );
                objc_registerClassPair(pair);
                pair as usize
            }
        });
        addr as *mut c_void
    }

    pub fn subscribe_power_events(
        callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        let cls_ptr = power_observer_class();
        if cls_ptr.is_null() {
            return Ok(PowerSubscriptionGuard::noop());
        }
        let _pool = AutoreleasePool::new();
        let shared: Arc<dyn Fn(PowerEvent) + Send + Sync> = Arc::from(callback);
        // SAFETY: Subscribes a retained Objective-C observer to `NSWorkspace` power/session
        // notifications and unregisters/releases it deterministically on guard drop.
        let observer_addr = unsafe {
            let observer = msg_ptr0(msg_ptr0(cls_ptr, sel(c"alloc")), sel(c"init"));
            if observer.is_null() {
                return Ok(PowerSubscriptionGuard::noop());
            }
            let addr = observer as usize;
            if let Ok(mut map) = power_registry().lock() {
                map.insert(addr, shared);
            }
            let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
            let nc = msg_ptr0(ws, sel(c"notificationCenter"));
            let add_sel = sel(c"addObserver:selector:name:object:");
            let wake_name = nsstring_from_str("NSWorkspaceDidWakeNotification");
            let screens_wake = nsstring_from_str("NSWorkspaceScreensDidWakeNotification");
            let session_active = nsstring_from_str("NSWorkspaceSessionDidBecomeActiveNotification");
            msg_void4_ptr(
                nc,
                add_sel,
                observer,
                sel(c"onSystemWake:"),
                wake_name,
                null_mut(),
            );
            msg_void4_ptr(
                nc,
                add_sel,
                observer,
                sel(c"onSessionActive:"),
                screens_wake,
                null_mut(),
            );
            msg_void4_ptr(
                nc,
                add_sel,
                observer,
                sel(c"onSessionActive:"),
                session_active,
                null_mut(),
            );
            addr
        };

        Ok(PowerSubscriptionGuard::new(move || {
            if let Ok(mut map) = power_registry().lock() {
                map.remove(&observer_addr);
            }
            let _pool = AutoreleasePool::new();
            // SAFETY: Removes the observer from `NSWorkspace.notificationCenter` and releases it.
            unsafe {
                let observer = observer_addr as *mut c_void;
                if !observer.is_null() {
                    let ws = msg_ptr0(cls(c"NSWorkspace"), sel(c"sharedWorkspace"));
                    let nc = msg_ptr0(ws, sel(c"notificationCenter"));
                    msg_void1_ptr(nc, sel(c"removeObserver:"), observer);
                    msg_void0(observer, sel(c"release"));
                }
            }
        }))
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use cbx_model::PlatformError;
    use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard};

    pub fn subscribe_power_events(
        _callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        Ok(PowerSubscriptionGuard::noop())
    }
}

pub(crate) use imp::subscribe_power_events;
