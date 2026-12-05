//! Linux X11 `dlopen("libX11.so.6")` + `dlopen("libXtst.so.6")` native synthetic paste,
//! physical key/mouse probing, and X11 global hotkey registration.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_input::{HotkeyCallback, HotkeyRegistrationGuard, PasteShortcut, parse_hotkey_spec};
use global_hotkey::hotkey::{HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::keymap::{
    XK_ALT_L, XK_ALT_R, XK_CONTROL_L, XK_CONTROL_R, XK_RETURN, XK_SHIFT_L, XK_SHIFT_R, XK_SUPER_L,
    XK_SUPER_R, XK_TAB, XK_V, global_code_for_main_key, plan_x11_paste_sequence, resolve_v_keycode,
    x11_keymap_has_keycode, x11_keysym_for_main_key,
};

const RTLD_LAZY: c_int = 1;
const RTLD_LOCAL: c_int = 0;
const CURRENT_TIME: c_ulong = 0;
const BUTTON1_MASK: c_uint = 1 << 8;
const BUTTON2_MASK: c_uint = 1 << 9;
const BUTTON3_MASK: c_uint = 1 << 10;

type XErrorHandler = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;

unsafe extern "C" fn x11_ignore_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

unsafe extern "C" {
    fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

trait ULongExt: Copy {
    fn from_u64(v: u64) -> Self;
}

impl ULongExt for u64 {
    fn from_u64(v: u64) -> Self {
        v
    }
}

impl ULongExt for u32 {
    fn from_u64(v: u64) -> Self {
        v as u32
    }
}

struct X11InputApi {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(Option<XErrorHandler>) -> Option<XErrorHandler>,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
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
    query_keymap: unsafe extern "C" fn(*mut c_void, *mut c_char) -> c_int,
    keysym_to_keycode: unsafe extern "C" fn(*mut c_void, c_ulong) -> u8,
    sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    xtest_query_extension: Option<
        unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> c_int,
    >,
    xtest_fake_key_event:
        Option<unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int>,
}

// SAFETY: Resolved dynamic library symbols stay valid and immutable for process lifetime.
unsafe impl Send for X11InputApi {}
// SAFETY: Shared Display access is strictly serialized behind `INPUT_CONN`.
unsafe impl Sync for X11InputApi {}

struct InputConn {
    api: &'static X11InputApi,
    dpy: *mut c_void,
    xtest_supported: Option<bool>,
}

// SAFETY: Exclusively owned inside `INPUT_CONN`.
unsafe impl Send for InputConn {}

impl Drop for InputConn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            // SAFETY: Closes Display opened in `with_conn`.
            unsafe {
                let _ = (self.api.close_display)(self.dpy);
            }
            self.dpy = null_mut();
        }
    }
}

static INPUT_API: OnceLock<Option<X11InputApi>> = OnceLock::new();
static INPUT_CONN: Mutex<Option<InputConn>> = Mutex::new(None);

fn load_api() -> Option<&'static X11InputApi> {
    if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
        return None;
    }
    INPUT_API
        .get_or_init(|| {
            // SAFETY: Dynamically loads minimal X11 input + optional libXtst symbols once and
            // installs a non-fatal error handler.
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
                            Some(std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn(
                                    *mut c_void,
                                    *mut c_int,
                                    *mut c_int,
                                    *mut c_int,
                                    *mut c_int,
                                ) -> c_int,
                            >(q)),
                            Some(std::mem::transmute::<
                                *mut c_void,
                                unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int,
                            >(fk)),
                        )
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };

                let api = X11InputApi {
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
                    sync: sym!(c"XSync", unsafe extern "C" fn(*mut c_void, c_int) -> c_int),
                    xtest_query_extension,
                    xtest_fake_key_event,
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

fn with_conn<R>(f: impl FnOnce(&mut InputConn) -> R) -> Option<R> {
    let api = load_api()?;
    let mut guard = INPUT_CONN.lock().ok()?;
    if guard.is_none() {
        // SAFETY: Opens one persistent Display serialized by `INPUT_CONN`.
        let dpy = unsafe { (api.open_display)(null()) };
        if dpy.is_null() {
            return None;
        }
        *guard = Some(InputConn {
            api,
            dpy,
            xtest_supported: None,
        });
    }
    guard.as_mut().map(f)
}

impl InputConn {
    fn read_keymap(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        // SAFETY: `XQueryKeymap` writes 32 key-bitmask bytes into `out`.
        unsafe {
            let _ = (self.api.query_keymap)(self.dpy, out.as_mut_ptr().cast::<c_char>());
        }
        out
    }

    fn keysym_to_keycode(&self, keysym: u64) -> u8 {
        // SAFETY: Translates X11 KeySym to hardware keycode (`0` if unmapped).
        unsafe { (self.api.keysym_to_keycode)(self.dpy, ULongExt::from_u64(keysym)) }
    }

    fn keymap_is_any_sym_down(&self, keymap: &[u8; 32], syms: &[u64]) -> bool {
        syms.iter().any(|&sym| {
            let kc = self.keysym_to_keycode(sym);
            x11_keymap_has_keycode(keymap, kc)
        })
    }

    fn pointer_mask(&self) -> Option<c_uint> {
        let mut qr_root: c_ulong = 0;
        let mut qr_child: c_ulong = 0;
        let mut rx: c_int = 0;
        let mut ry: c_int = 0;
        let mut wx: c_int = 0;
        let mut wy: c_int = 0;
        let mut mask: c_uint = 0;
        // SAFETY: Read-only root pointer mask query.
        let ok = unsafe {
            let root = (self.api.default_root_window)(self.dpy);
            (self.api.query_pointer)(
                self.dpy,
                root,
                &mut qr_root,
                &mut qr_child,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            )
        };
        (ok != 0).then_some(mask)
    }

    fn xtest_supported(&mut self) -> bool {
        if let Some(cached) = self.xtest_supported {
            return cached;
        }
        let supported = match (
            self.api.xtest_query_extension,
            self.api.xtest_fake_key_event,
        ) {
            (Some(query_ext), Some(_)) => {
                let mut ev_base = 0;
                let mut err_base = 0;
                let mut major = 0;
                let mut minor = 0;
                // SAFETY: Out pointers are valid stack-allocated `c_int`s.
                let ok = unsafe {
                    query_ext(
                        self.dpy,
                        &mut ev_base,
                        &mut err_base,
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

    fn xtest_fake_key(&self, keycode: u8, is_press: bool) -> bool {
        let Some(fake_key) = self.api.xtest_fake_key_event else {
            return false;
        };
        if keycode == 0 {
            return false;
        }
        let flag: c_int = if is_press { 1 } else { 0 };
        // SAFETY: Dispatches synthetic press/release for validated non-zero `keycode`.
        let status = unsafe { fake_key(self.dpy, c_uint::from(keycode), flag, CURRENT_TIME) };
        status != 0
    }

    fn sync(&self) {
        // SAFETY: Synchronizes queued X11 events with the server.
        unsafe {
            let _ = (self.api.sync)(self.dpy, 0);
        }
    }
}

pub fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool {
    let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
        return false;
    };
    if !(parsed.ctrl || parsed.alt || parsed.shift || parsed.meta) {
        return false;
    }
    with_conn(|conn| {
        let km = conn.read_keymap();
        (!parsed.ctrl || conn.keymap_is_any_sym_down(&km, &[XK_CONTROL_L, XK_CONTROL_R]))
            && (!parsed.alt || conn.keymap_is_any_sym_down(&km, &[XK_ALT_L, XK_ALT_R]))
            && (!parsed.shift || conn.keymap_is_any_sym_down(&km, &[XK_SHIFT_L, XK_SHIFT_R]))
            && (!parsed.meta || conn.keymap_is_any_sym_down(&km, &[XK_SUPER_L, XK_SUPER_R]))
    })
    .unwrap_or(false)
}

pub fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool {
    let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
        return false;
    };
    let Some(sym) = x11_keysym_for_main_key(&parsed.main_key) else {
        return false;
    };
    with_conn(|conn| {
        let km = conn.read_keymap();
        conn.keymap_is_any_sym_down(&km, &[sym])
    })
    .unwrap_or(false)
}

pub fn are_any_modifiers_held() -> bool {
    with_conn(|conn| {
        let km = conn.read_keymap();
        conn.keymap_is_any_sym_down(
            &km,
            &[
                XK_CONTROL_L,
                XK_CONTROL_R,
                XK_ALT_L,
                XK_ALT_R,
                XK_SHIFT_L,
                XK_SHIFT_R,
                XK_SUPER_L,
                XK_SUPER_R,
            ],
        )
    })
    .unwrap_or(false)
}

pub fn is_left_mouse_button_down() -> bool {
    with_conn(|conn| {
        conn.pointer_mask()
            .is_none_or(|mask| (mask & BUTTON1_MASK) != 0)
    })
    .unwrap_or(false)
}

pub fn is_any_mouse_button_down() -> bool {
    with_conn(|conn| {
        conn.pointer_mask()
            .is_some_and(|mask| (mask & (BUTTON1_MASK | BUTTON2_MASK | BUTTON3_MASK)) != 0)
    })
    .unwrap_or(false)
}

pub fn simulate_paste(shortcut: PasteShortcut) -> Result<(), PlatformError> {
    let res = with_conn(|conn| {
        if !conn.xtest_supported() {
            return Err(PlatformError::Unsupported(
                "libXtst.so.6 or XTEST extension is unavailable".to_owned(),
            ));
        }

        let ctrl_kc = match conn.keysym_to_keycode(XK_CONTROL_L) {
            0 => conn.keysym_to_keycode(XK_CONTROL_R),
            kc => kc,
        };
        if ctrl_kc == 0 {
            return Err(PlatformError::InputSimulation(
                "failed to resolve X11 keycode for Control modifier".to_owned(),
            ));
        }

        let shift_kc = if shortcut == PasteShortcut::CtrlShiftV {
            let kc = match conn.keysym_to_keycode(XK_SHIFT_L) {
                0 => conn.keysym_to_keycode(XK_SHIFT_R),
                kc => kc,
            };
            if kc == 0 {
                return Err(PlatformError::InputSimulation(
                    "failed to resolve X11 keycode for Shift modifier".to_owned(),
                ));
            }
            Some(kc)
        } else {
            None
        };

        let v_kc = resolve_v_keycode(conn.keysym_to_keycode(XK_V));
        let sequence = plan_x11_paste_sequence(shortcut, ctrl_kc, shift_kc, v_kc);

        let mut all_ok = true;
        let mut pressed_stack: Vec<u8> = Vec::with_capacity(3);
        for (kc, is_press) in sequence {
            if is_press {
                if conn.xtest_fake_key(kc, true) {
                    pressed_stack.push(kc);
                } else {
                    all_ok = false;
                    break;
                }
            } else {
                if !conn.xtest_fake_key(kc, false) {
                    all_ok = false;
                }
                if let Some(pos) = pressed_stack.iter().rposition(|&p| p == kc) {
                    pressed_stack.remove(pos);
                }
            }
        }

        // Always release any remaining pressed keys in strict reverse order so modifiers never stick.
        while let Some(kc) = pressed_stack.pop() {
            let _ = conn.xtest_fake_key(kc, false);
        }
        conn.sync();

        if all_ok {
            Ok(())
        } else {
            Err(PlatformError::InputSimulation(
                "XTestFakeKeyEvent paste sequence failed".to_owned(),
            ))
        }
    });

    res.unwrap_or_else(|| {
        Err(PlatformError::Unsupported(
            "X11 display unavailable for synthetic paste".to_owned(),
        ))
    })
}

pub fn simulate_key_tap(key: SimulatedKey) -> Result<(), PlatformError> {
    let sym = match key {
        SimulatedKey::Tab => XK_TAB,
        SimulatedKey::Enter => XK_RETURN,
    };
    let res = with_conn(|conn| {
        if !conn.xtest_supported() {
            return Err(PlatformError::Unsupported(
                "libXtst.so.6 or XTEST extension is unavailable".to_owned(),
            ));
        }
        let kc = conn.keysym_to_keycode(sym);
        if kc == 0 {
            return Err(PlatformError::InputSimulation(
                "failed to resolve X11 keycode for simulated key".to_owned(),
            ));
        }
        if !conn.xtest_fake_key(kc, true) {
            return Err(PlatformError::InputSimulation(
                "XTestFakeKeyEvent key press failed".to_owned(),
            ));
        }
        let released = conn.xtest_fake_key(kc, false);
        conn.sync();
        if released {
            Ok(())
        } else {
            Err(PlatformError::InputSimulation(
                "XTestFakeKeyEvent key release failed".to_owned(),
            ))
        }
    });

    res.unwrap_or_else(|| {
        Err(PlatformError::Unsupported(
            "X11 display unavailable for synthetic key tap".to_owned(),
        ))
    })
}

fn to_global_hotkey(spec: &str) -> Option<HotKey> {
    let parsed = parse_hotkey_spec(spec)?;
    let code = global_code_for_main_key(&parsed.main_key)?;
    let mut mods = Modifiers::empty();
    if parsed.ctrl {
        mods |= Modifiers::CONTROL;
    }
    if parsed.alt {
        mods |= Modifiers::ALT;
    }
    if parsed.shift {
        mods |= Modifiers::SHIFT;
    }
    if parsed.meta {
        mods |= Modifiers::META;
    }
    Some(HotKey::new(
        if mods.is_empty() { None } else { Some(mods) },
        code,
    ))
}

pub fn register_hotkeys(
    toggle_spec: &str,
    compact_spec: &str,
    pause_spec: &str,
    callback: HotkeyCallback,
) -> Result<HotkeyRegistrationGuard, PlatformError> {
    let manager = GlobalHotKeyManager::new()
        .map_err(|err| PlatformError::Hotkey(format!("init X11 hotkey manager failed: {err}")))?;

    let mut registered = Vec::with_capacity(3);
    let mut register_slot = |spec: &str| -> Option<u32> {
        let hk = to_global_hotkey(spec)?;
        match manager.register(hk) {
            Ok(()) => {
                registered.push(hk);
                Some(hk.id())
            }
            Err(err) => {
                tracing::warn!(shortcut = spec, error = %err, "X11 global hotkey slot unavailable");
                None
            }
        }
    };

    let toggle_id = register_slot(toggle_spec);
    let compact_id = register_slot(compact_spec);
    let pause_id = register_slot(pause_spec);

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let receiver = GlobalHotKeyEvent::receiver().clone();

    let _ = std::thread::Builder::new()
        .name("cbx-linux-x11-hotkey".to_owned())
        .spawn(move || {
            while !stop_worker.load(Ordering::Acquire) {
                let Ok(ev) = receiver.recv() else {
                    break;
                };
                if stop_worker.load(Ordering::Acquire) {
                    break;
                }
                let kind = match (ev.id, ev.state) {
                    (id, HotKeyState::Pressed) if Some(id) == toggle_id => {
                        Some(HotkeyEventKind::TogglePanelPressed)
                    }
                    (id, HotKeyState::Released) if Some(id) == toggle_id => {
                        Some(HotkeyEventKind::TogglePanelReleased)
                    }
                    (id, HotKeyState::Pressed) if Some(id) == compact_id => {
                        Some(HotkeyEventKind::ToggleCompactPressed)
                    }
                    (id, HotKeyState::Pressed) if Some(id) == pause_id => {
                        Some(HotkeyEventKind::TogglePausePressed)
                    }
                    _ => None,
                };
                if let Some(k) = kind {
                    callback(k);
                }
            }
        });

    Ok(HotkeyRegistrationGuard::new(move || {
        stop.store(true, Ordering::Release);
        for hk in registered {
            let _ = manager.unregister(hk);
        }
    }))
}
