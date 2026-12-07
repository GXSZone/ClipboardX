//! Win32 `WH_KEYBOARD_LL` worker threads, Start-menu mask key synthesis, power-resume hook
//! reinstallation, and deterministic `UnhookWindowsHookEx` teardown.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::OnceLock;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread::{self, JoinHandle};

use cbx_model::{HotkeyEventKind, PlatformError};
use cbx_plat_input::{CapturedHotkeyEvent, HotkeyModifiers, PlannedHookBinding};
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
    RegisterClassW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL, WINDOW_EX_STYLE,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::hook_engine::{
    CaptureDecisionEngine, HookDecisionEngine, RawKeyInput, is_power_resume_event,
};
use crate::sim::is_vk_down;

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

/// Active Windows low-level keyboard hook for overridden `Win+*` system hotkeys.
pub(crate) struct WinHotkeyHook {
    inner: HookWorker<HotkeyEventKind>,
}

impl WinHotkeyHook {
    pub(crate) fn start(bindings: Vec<PlannedHookBinding>) -> Result<Self, PlatformError> {
        let inner = start_runtime_hook(bindings)?;
        Ok(Self { inner })
    }

    pub(crate) fn try_recv(&self) -> Option<HotkeyEventKind> {
        self.inner.try_recv()
    }
}

/// Short-lived Windows low-level keyboard hook active only while recording a hotkey in Settings.
pub(crate) struct WinHotkeyCaptureGuard {
    inner: HookWorker<CapturedHotkeyEvent>,
}

impl WinHotkeyCaptureGuard {
    pub(crate) fn start() -> Result<Option<Self>, PlatformError> {
        let inner = start_capture_hook()?;
        Ok(Some(Self { inner }))
    }

    pub(crate) fn try_recv(&self) -> Option<CapturedHotkeyEvent> {
        self.inner.try_recv()
    }
}

struct RuntimeThreadState {
    engine: HookDecisionEngine,
    tx: SyncSender<HotkeyEventKind>,
    hhook: Option<HHOOK>,
}

struct CaptureThreadState {
    engine: CaptureDecisionEngine,
    tx: SyncSender<CapturedHotkeyEvent>,
}

thread_local! {
    static RUNTIME_STATE: RefCell<Option<RuntimeThreadState>> = const { RefCell::new(None) };
    static CAPTURE_STATE: RefCell<Option<CaptureThreadState>> = const { RefCell::new(None) };
}

struct HookWorker<T> {
    thread_id: u32,
    rx: Receiver<T>,
    join_handle: Option<JoinHandle<()>>,
}

impl<T> HookWorker<T> {
    fn try_recv(&self) -> Option<T> {
        self.rx.try_recv().ok()
    }
}

impl<T> Drop for HookWorker<T> {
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

fn start_runtime_hook(
    bindings: Vec<PlannedHookBinding>,
) -> Result<HookWorker<HotkeyEventKind>, PlatformError> {
    let (event_tx, event_rx) = mpsc::sync_channel::<HotkeyEventKind>(32);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

    let handle = thread::Builder::new()
        .name("clipboardx-hotkey-hook".to_owned())
        .spawn(move || {
            ensure_message_queue();
            RUNTIME_STATE.with(|cell| {
                *cell.borrow_mut() = Some(RuntimeThreadState {
                    engine: HookDecisionEngine::new(bindings),
                    tx: event_tx,
                    hhook: None,
                });
            });

            match install_keyboard_hook(runtime_hook_proc) {
                Ok(h) => {
                    RUNTIME_STATE.with(|cell| {
                        if let Some(state) = cell.borrow_mut().as_mut() {
                            state.hhook = Some(h);
                        }
                    });
                    let power_hwnd = create_power_watcher_window();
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
                    let active_hook = RUNTIME_STATE.with(|cell| {
                        cell.borrow_mut()
                            .take()
                            .and_then(|mut state| state.hhook.take())
                    });
                    if let Some(hhook) = active_hook {
                        uninstall_keyboard_hook(hhook);
                    }
                }
                Err(err) => {
                    RUNTIME_STATE.with(|cell| {
                        *cell.borrow_mut() = None;
                    });
                    let _ = ready_tx.send(Err(err));
                }
            }
        })
        .map_err(|err| PlatformError::Hotkey(format!("spawn hotkey hook thread failed: {err}")))?;

    let thread_id = ready_rx
        .recv()
        .map_err(|_| PlatformError::Hotkey("hotkey hook thread exited before init".to_owned()))?
        .map_err(PlatformError::Hotkey)?;

    Ok(HookWorker {
        thread_id,
        rx: event_rx,
        join_handle: Some(handle),
    })
}

fn start_capture_hook() -> Result<HookWorker<CapturedHotkeyEvent>, PlatformError> {
    let (event_tx, event_rx) = mpsc::sync_channel::<CapturedHotkeyEvent>(8);
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

    let handle = thread::Builder::new()
        .name("clipboardx-hotkey-capture".to_owned())
        .spawn(move || {
            ensure_message_queue();
            CAPTURE_STATE.with(|cell| {
                *cell.borrow_mut() = Some(CaptureThreadState {
                    engine: CaptureDecisionEngine::new(),
                    tx: event_tx,
                });
            });

            let hhook = match install_keyboard_hook(capture_hook_proc) {
                Ok(h) => {
                    // SAFETY: `GetCurrentThreadId` has no preconditions.
                    let tid = unsafe { GetCurrentThreadId() };
                    let _ = ready_tx.send(Ok(tid));
                    h
                }
                Err(err) => {
                    CAPTURE_STATE.with(|cell| {
                        *cell.borrow_mut() = None;
                    });
                    let _ = ready_tx.send(Err(err));
                    return;
                }
            };

            run_message_loop();
            uninstall_keyboard_hook(hhook);
            CAPTURE_STATE.with(|cell| {
                *cell.borrow_mut() = None;
            });
        })
        .map_err(|err| {
            PlatformError::Hotkey(format!("spawn hotkey capture thread failed: {err}"))
        })?;

    let thread_id = ready_rx
        .recv()
        .map_err(|_| PlatformError::Hotkey("hotkey capture thread exited before init".to_owned()))?
        .map_err(PlatformError::Hotkey)?;

    Ok(HookWorker {
        thread_id,
        rx: event_rx,
        join_handle: Some(handle),
    })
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

fn reinstall_runtime_hook_on_power_resume() {
    RUNTIME_STATE.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(state) = borrow.as_mut() else {
            return;
        };
        state.engine.reset_latched_state();
        if let Some(old_hook) = state.hhook.take() {
            uninstall_keyboard_hook(old_hook);
        }
        match install_keyboard_hook(runtime_hook_proc) {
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
        reinstall_runtime_hook_on_power_resume();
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
    static MASK_TX: OnceLock<SyncSender<()>> = OnceLock::new();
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

unsafe extern "system" fn runtime_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && let Some(input) = parse_hook_input(wparam, lparam)
        && !input.is_injected_self
    {
        let decision = RUNTIME_STATE.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return None;
            };
            let state = borrow.as_mut()?;
            let dec = state.engine.process(input);
            if let Some(ev) = dec.emit {
                let _ = state.tx.try_send(ev);
            }
            Some(dec)
        });

        if let Some(dec) = decision {
            if dec.send_win_mask {
                schedule_win_menu_mask();
            }
            if dec.suppress {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: Forwarding unhandled hook events to `CallNextHookEx` is required by Win32.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn capture_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && let Some(input) = parse_hook_input(wparam, lparam)
        && !input.is_injected_self
    {
        let decision = CAPTURE_STATE.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return None;
            };
            let state = borrow.as_mut()?;
            let dec = state.engine.process(input);
            if let Some(ev) = dec.event.clone() {
                let _ = state.tx.try_send(ev);
            }
            Some(dec)
        });

        if let Some(dec) = decision {
            if dec.send_win_mask {
                schedule_win_menu_mask();
            }
            if dec.suppress {
                return LRESULT(1);
            }
        }
    }
    // SAFETY: Forwarding unhandled hook events to `CallNextHookEx` is required by Win32.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
