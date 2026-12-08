//! Win32 `WH_KEYBOARD_LL` worker thread message pump, Start-menu mask key synthesis,
//! power-resume hook reinstallation, and deterministic `UnhookWindowsHookEx` teardown.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::{OnceLock, mpsc};
use std::thread::{self, JoinHandle};

use cbx_model::PlatformError;
use cbx_platform_shared::HotkeyModifiers;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW,
    RegisterClassW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WINDOW_EX_STYLE, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::ffi::win32_hwnd::is_vk_down;

/// Tag placed in `KEYBDINPUT::dwExtraInfo` so our hook callback ignores our own mask keyup.
const CLIPBOARDX_MASK_EXTRA_INFO: usize = 0x4342_584D;
/// Unassigned virtual key used to suppress the Start menu after intercepting `Win+*`.
const VK_WIN_MASK: u16 = 0xE8;
const POWER_WATCHER_CLASS_UTF16: &[u16] = &[
    b'C' as u16,
    b'l' as u16,
    b'i' as u16,
    b'p' as u16,
    b'b' as u16,
    b'o' as u16,
    b'a' as u16,
    b'r' as u16,
    b'd' as u16,
    b'X' as u16,
    b'H' as u16,
    b'o' as u16,
    b'o' as u16,
    b'k' as u16,
    b'P' as u16,
    b'w' as u16,
    b'r' as u16,
    0,
];

/// Win32 power-management broadcast message ID (`WM_POWERBROADCAST`).
pub(crate) const WM_POWERBROADCAST_MSG: u32 = 0x0218;
/// System resumed from sleep/hibernation with user interaction (`PBT_APMRESUMESUSPEND`).
pub(crate) const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
/// System resumed automatically from sleep/hibernation (`PBT_APMRESUMEAUTOMATIC`).
pub(crate) const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

/// Returns `true` when `(msg, wparam)` represents a Windows sleep/hibernate wake event that
/// requires reinstalling `WH_KEYBOARD_LL` and clearing any latched key state.
pub(crate) const fn is_power_resume_event(msg: u32, wparam: usize) -> bool {
    msg == WM_POWERBROADCAST_MSG
        && (wparam == PBT_APMRESUMESUSPEND_PARAM || wparam == PBT_APMRESUMEAUTOMATIC_PARAM)
}

/// Normalized keyboard event extracted from a `WH_KEYBOARD_LL` `KBDLLHOOKSTRUCT` notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawKeyInput {
    pub(crate) vk: u32,
    pub(crate) is_key_down: bool,
    pub(crate) is_injected_self: bool,
    pub(crate) physical_mods: HotkeyModifiers,
}

/// Immediate disposition returned to the `WH_KEYBOARD_LL` callback after evaluating [`RawKeyInput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LowLevelHookAction {
    pub(crate) suppress: bool,
    pub(crate) send_win_mask: bool,
}

/// Per-thread state handler invoked synchronously inside the dedicated `WH_KEYBOARD_LL` thread.
pub(crate) trait LowLevelKeyHandler: Send + 'static {
    fn on_key(&mut self, input: RawKeyInput) -> LowLevelHookAction;
    fn on_power_resume(&mut self) {}
}

struct HookThreadState {
    handler: Box<dyn LowLevelKeyHandler>,
    hhook: Option<HHOOK>,
}

thread_local! {
    static THREAD_HOOK_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
}

/// Dedicated Win32 `WH_KEYBOARD_LL` thread that unhooks cleanly via `WM_QUIT` on drop.
pub(crate) struct LowLevelKeyboardHook {
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl LowLevelKeyboardHook {
    pub(crate) fn start(
        thread_name: &str,
        watch_power_resume: bool,
        handler: Box<dyn LowLevelKeyHandler>,
    ) -> Result<Self, PlatformError> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
        let label = thread_name.to_owned();

        let handle = thread::Builder::new()
            .name(label.clone())
            .spawn(move || {
                ensure_message_queue();
                THREAD_HOOK_STATE.with(|cell| {
                    *cell.borrow_mut() = Some(HookThreadState {
                        handler,
                        hhook: None,
                    });
                });

                match install_keyboard_hook(ll_keyboard_hook_proc) {
                    Ok(h) => {
                        THREAD_HOOK_STATE.with(|cell| {
                            if let Some(state) = cell.borrow_mut().as_mut() {
                                state.hhook = Some(h);
                            }
                        });
                        let power_hwnd = if watch_power_resume {
                            create_power_watcher_window()
                        } else {
                            None
                        };
                        // SAFETY: `GetCurrentThreadId` has no preconditions.
                        let tid = unsafe { GetCurrentThreadId() };
                        let _ = ready_tx.send(Ok(tid));

                        run_message_loop();

                        if let Some(hwnd) = power_hwnd {
                            // SAFETY: `hwnd` was created on this thread by `create_power_watcher_window`.
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        let active_hook = THREAD_HOOK_STATE.with(|cell| {
                            cell.borrow_mut()
                                .take()
                                .and_then(|mut state| state.hhook.take())
                        });
                        if let Some(hhook) = active_hook {
                            uninstall_keyboard_hook(hhook);
                        }
                    }
                    Err(err) => {
                        THREAD_HOOK_STATE.with(|cell| {
                            *cell.borrow_mut() = None;
                        });
                        let _ = ready_tx.send(Err(err));
                    }
                }
            })
            .map_err(|err| PlatformError::Hotkey(format!("spawn {label} thread failed: {err}")))?;

        let thread_id = ready_rx
            .recv()
            .map_err(|_| PlatformError::Hotkey(format!("{thread_name} thread exited before init")))?
            .map_err(PlatformError::Hotkey)?;

        Ok(Self {
            thread_id,
            join_handle: Some(handle),
        })
    }
}

impl Drop for LowLevelKeyboardHook {
    fn drop(&mut self) {
        // SAFETY: `self.thread_id` was captured from the live hook worker thread after its
        // message queue was created via `PeekMessageW`. Posting `WM_QUIT` wakes `GetMessageW`
        // so the thread unhooks and exits cleanly.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn ensure_message_queue() {
    let mut msg = MSG::default();
    // SAFETY: `PeekMessageW` with `PM_NOREMOVE` forces Windows to materialize a thread message
    // queue before `ready_tx` publishes the thread ID for `PostThreadMessageW(WM_QUIT)`.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
}

fn install_keyboard_hook(
    proc: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT,
) -> Result<HHOOK, String> {
    // SAFETY: `proc` is a valid `WH_KEYBOARD_LL` callback running on this thread's message loop.
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(proc), None, 0) }
        .map_err(|err| format!("SetWindowsHookExW(WH_KEYBOARD_LL) failed: {err}"))
}

fn uninstall_keyboard_hook(hhook: HHOOK) {
    // SAFETY: `hhook` was returned by `SetWindowsHookExW` on this thread and is unhooked once.
    unsafe {
        let _ = UnhookWindowsHookEx(hhook);
    }
}

fn create_power_watcher_window() -> Option<HWND> {
    // SAFETY: Registers a process-wide hidden window class once (idempotent if already
    // registered) and creates an invisible 0x0 top-level `WS_POPUP` window on the hook thread
    // so `WM_POWERBROADCAST` wake broadcasts reach `power_watcher_wndproc`.
    unsafe {
        let hmodule = GetModuleHandleW(None).ok()?;
        let hinstance = HINSTANCE(hmodule.0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(power_watcher_wndproc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(POWER_WATCHER_CLASS_UTF16.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(POWER_WATCHER_CLASS_UTF16.as_ptr()),
            PCWSTR(POWER_WATCHER_CLASS_UTF16.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
        .ok()
    }
}

fn reinstall_hook_on_power_resume() {
    THREAD_HOOK_STATE.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(state) = borrow.as_mut() else {
            return;
        };
        state.handler.on_power_resume();
        if let Some(old_hook) = state.hhook.take() {
            uninstall_keyboard_hook(old_hook);
        }
        match install_keyboard_hook(ll_keyboard_hook_proc) {
            Ok(new_hook) => {
                state.hhook = Some(new_hook);
                tracing::debug!("reinstalled Windows WH_KEYBOARD_LL hook after power resume");
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to reinstall Windows WH_KEYBOARD_LL hook after power resume"
                );
            }
        }
    });
}

unsafe extern "system" fn power_watcher_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if is_power_resume_event(msg, wparam.0) {
        reinstall_hook_on_power_resume();
    }
    // SAFETY: Delegates default message handling to `DefWindowProcW`.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run_message_loop() {
    let mut msg = MSG::default();
    loop {
        // SAFETY: `GetMessageW` blocks until a message or `WM_QUIT` arrives for this thread.
        let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if res.0 <= 0 {
            break;
        }
        // SAFETY: Dispatches window messages (including `WM_POWERBROADCAST`) to our hidden `WndProc`.
        unsafe {
            let _ = DispatchMessageW(&msg);
        }
    }
}

fn parse_hook_input(wparam: WPARAM, lparam: LPARAM) -> Option<RawKeyInput> {
    let msg = wparam.0 as u32;
    let is_key_down = match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return None,
    };
    if lparam.0 == 0 {
        return None;
    }
    // SAFETY: For `WH_KEYBOARD_LL` with `nCode == HC_ACTION`, Windows guarantees `lparam`
    // points to a valid `KBDLLHOOKSTRUCT` for the duration of the hook callback.
    let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    let is_injected_self = kb.dwExtraInfo == CLIPBOARDX_MASK_EXTRA_INFO;
    let physical_mods = query_physical_modifiers();
    Some(RawKeyInput {
        vk: kb.vkCode,
        is_key_down,
        is_injected_self,
        physical_mods,
    })
}

fn query_physical_modifiers() -> HotkeyModifiers {
    HotkeyModifiers {
        ctrl: is_vk_down(i32::from(VK_CONTROL.0)),
        alt: is_vk_down(i32::from(VK_MENU.0)),
        shift: is_vk_down(i32::from(VK_SHIFT.0)),
        meta: is_vk_down(i32::from(VK_LWIN.0)) || is_vk_down(i32::from(VK_RWIN.0)),
    }
}

fn schedule_win_menu_mask() {
    static MASK_TX: OnceLock<mpsc::SyncSender<()>> = OnceLock::new();
    let tx = MASK_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<()>(8);
        let _ = thread::Builder::new()
            .name("clipboardx-win-mask".to_owned())
            .spawn(move || {
                while rx.recv().is_ok() {
                    send_win_menu_mask();
                }
            });
        tx
    });
    let _ = tx.try_send(());
}

fn send_win_menu_mask() {
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(VK_WIN_MASK),
                wScan: 0,
                dwFlags: KEYEVENTF_KEYUP,
                time: 0,
                dwExtraInfo: CLIPBOARDX_MASK_EXTRA_INFO,
            },
        },
    };
    // SAFETY: `input` is a fully initialized single `INPUT_KEYBOARD` record with exact struct
    // size; `dwExtraInfo` tags the event so our hook passes it straight through.
    unsafe {
        let _ = SendInput(&[input], size_of::<INPUT>() as i32);
    }
}

unsafe extern "system" fn ll_keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32
        && let Some(input) = parse_hook_input(wparam, lparam)
        && !input.is_injected_self
    {
        let action = THREAD_HOOK_STATE.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return None;
            };
            let state = borrow.as_mut()?;
            Some(state.handler.on_key(input))
        });

        if let Some(act) = action {
            if act.send_win_mask {
                schedule_win_menu_mask();
            }
            if act.suppress {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: Forwarding unhandled hook events to `CallNextHookEx` is required by Win32.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

const HOTKEY_PUMP_CLASS_UTF16: &[u16] = &[
    b'C' as u16,
    b'l' as u16,
    b'i' as u16,
    b'p' as u16,
    b'b' as u16,
    b'o' as u16,
    b'a' as u16,
    b'r' as u16,
    b'd' as u16,
    b'X' as u16,
    b'H' as u16,
    b'k' as u16,
    b'P' as u16,
    b'u' as u16,
    b'm' as u16,
    b'p' as u16,
    0,
];

/// Thread-affine state hosted inside [`PowerAwareMessagePump`] across `WM_HOTKEY` and
/// `WM_POWERBROADCAST` wake notifications.
pub(crate) trait PowerResumePumpState {
    fn on_power_resume(&mut self);
    fn teardown(&mut self);
}

thread_local! {
    static THREAD_PUMP_STATE: RefCell<Option<Box<dyn PowerResumePumpState>>> =
        const { RefCell::new(None) };
}

unsafe extern "system" fn hotkey_pump_power_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if is_power_resume_event(msg, wparam.0) {
        THREAD_PUMP_STATE.with(|cell| {
            if let Ok(mut borrow) = cell.try_borrow_mut()
                && let Some(state) = borrow.as_mut()
            {
                state.on_power_resume();
            }
        });
    }
    // SAFETY: Delegates default message processing to `DefWindowProcW`.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn create_hotkey_pump_power_window() -> Option<HWND> {
    // SAFETY: Registers a hidden top-level window class (idempotent across calls) and creates
    // a 0x0 top-level `WS_EX_TOOLWINDOW | WS_POPUP` window (`hWndParent = None`) on the pump
    // thread so `WM_POWERBROADCAST` wake broadcasts reach `hotkey_pump_power_wndproc`.
    unsafe {
        let hmodule = GetModuleHandleW(None).ok()?;
        let hinstance = HINSTANCE(hmodule.0);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(hotkey_pump_power_wndproc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(HOTKEY_PUMP_CLASS_UTF16.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(HOTKEY_PUMP_CLASS_UTF16.as_ptr()),
            PCWSTR(HOTKEY_PUMP_CLASS_UTF16.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinstance),
            None,
        )
        .ok()
    }
}

/// Dedicated Win32 message-pump worker hosting thread-affine `RegisterHotKey` registrations
/// alongside a top-level `WM_POWERBROADCAST` listener that rebinds slots after sleep/hibernate.
pub(crate) struct PowerAwareMessagePump {
    thread_id: u32,
    join_handle: Option<JoinHandle<()>>,
}

impl PowerAwareMessagePump {
    pub(crate) fn start<T, F>(
        thread_name: &str,
        init_on_thread: F,
    ) -> Result<(Self, T), PlatformError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<(Box<dyn PowerResumePumpState>, T), PlatformError> + Send + 'static,
    {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(u32, T), PlatformError>>(1);
        let label = thread_name.to_owned();

        let handle = thread::Builder::new()
            .name(label.clone())
            .spawn(move || {
                ensure_message_queue();
                let (state, meta) = match init_on_thread() {
                    Ok(pair) => pair,
                    Err(err) => {
                        let _ = ready_tx.send(Err(err));
                        return;
                    }
                };
                let power_hwnd = create_hotkey_pump_power_window();
                THREAD_PUMP_STATE.with(|cell| {
                    *cell.borrow_mut() = Some(state);
                });

                // SAFETY: `GetCurrentThreadId` has no preconditions.
                let tid = unsafe { GetCurrentThreadId() };
                let _ = ready_tx.send(Ok((tid, meta)));

                let mut msg = MSG::default();
                loop {
                    // SAFETY: `None` pumps all thread messages (`WM_HOTKEY` and `WM_POWERBROADCAST`).
                    let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                    if res.0 <= 0 {
                        break;
                    }
                    // SAFETY: Translates and dispatches window messages to their target `WndProc`.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                if let Some(hwnd) = power_hwnd {
                    // SAFETY: `hwnd` was created on this pump thread.
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                }
                if let Some(mut state) = THREAD_PUMP_STATE.with(|cell| cell.borrow_mut().take()) {
                    state.teardown();
                }
            })
            .map_err(|err| PlatformError::Hotkey(format!("spawn {label} thread failed: {err}")))?;

        match ready_rx.recv() {
            Ok(Ok((thread_id, meta))) => Ok((
                Self {
                    thread_id,
                    join_handle: Some(handle),
                },
                meta,
            )),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(PlatformError::Hotkey(format!(
                    "{thread_name} thread exited before init"
                )))
            }
        }
    }
}

impl Drop for PowerAwareMessagePump {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: `self.thread_id` belongs to our live message-pump worker thread whose
            // queue was materialized via `PeekMessageW` before publishing `thread_id`.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            self.thread_id = 0;
        }
        if let Some(handle) = self.join_handle.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}
