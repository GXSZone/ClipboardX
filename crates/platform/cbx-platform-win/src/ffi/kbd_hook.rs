//! Win32 `WH_KEYBOARD_LL` worker thread message pump, Start/Alt-menu mask key synthesis,
//! hook-stream logical modifier tracking, LIFO chain priority refresh, low-level virtual-key
//! canonicalization, power-resume hook reinstallation, and deterministic `UnhookWindowsHookEx`.

use std::cell::RefCell;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::{self, JoinHandle};

use cbx_model::{KeyInjectionKind, PassivePanelKeyEvent, PlatformError, SimulatedKey};
use cbx_platform_shared::{
    ChordKey, HeldModifierKeys, HookStreamModifierTracker, HotkeyModifiers,
    PassiveOverlayWakeupCallback, PasteShortcut, plan_modifier_aware_paste_steps,
};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentThreadId, INFINITE, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN,
    VK_MENU, VK_RCONTROL, VK_RETURN, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_TAB, VK_V,
};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT,
    RIDEV_INPUTSINK, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, KillTimer, LLKHF_INJECTED, MSG, PM_NOREMOVE, PeekMessageW,
    PostMessageW, PostThreadMessageW, RegisterClassW, SetTimer, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WM_HOTKEY, WM_INPUT,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW,
    WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::PCWSTR;

use crate::ffi::win32_hwnd::{OwnedHandle, is_vk_down};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetTickCount64() -> u64;
}

pub(crate) fn current_tick_ms() -> u64 {
    // SAFETY: `GetTickCount64` is a thread-safe kernel monotonic millisecond counter.
    unsafe { GetTickCount64() }
}

const WATCHDOG_TIMER_ID: usize = 0xCB01;
/// Watchdog cadence: short enough that a physical key missed by a silently unhooked low-level
/// hook is detected and repaired within a couple of seconds.
const WATCHDOG_TIMER_INTERVAL_MS: u32 = 2_000;
/// Tolerance between the raw-input notification and the low-level hook callback for the same
/// keystroke; ordering of WM_INPUT vs WH_KEYBOARD_LL delivery is not strictly guaranteed, so a
/// raw key is only treated as "missed by the hook" when it arrived clearly after the hook tick.
const SILENT_UNHOOK_RACE_TOLERANCE_MS: u64 = 250;
const SILENT_UNHOOK_REINSTALL_COOLDOWN_MS: u64 = 10_000;
const WM_APP_REFRESH_HOOK_ORDER: u32 = 0x80CB;
const HOOK_ORDER_REFRESH_COOLDOWN_MS: u64 = 2_500;
/// HID usage page/usage for generic keyboard raw input (`UsagePage.Generic`, `Usage.Keyboard`).
const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_KEYBOARD: u16 = 0x06;

/// Pure watchdog decision determining whether `WH_KEYBOARD_LL` was silently unhooked by Windows
/// after a `LowLevelHooksTimeout` (300ms) stall.
///
/// Evidence comes from raw keyboard input (WM_INPUT, physical keyboard usage page), not from
/// `GetLastInputInfo` which also advances for mouse movement/clicks. A reinstall is warranted
/// only when a raw keyboard event was observed clearly after the last hook callback tick
/// (`last_raw_keyboard_tick_ms > last_hook_tick_ms + tolerance`) and the cooldown has elapsed.
pub(crate) const fn should_reinstall_silently_unhooked(
    last_raw_keyboard_tick_ms: u64,
    now_tick_ms: u64,
    last_hook_tick_ms: u64,
    last_reinstall_tick_ms: u64,
) -> bool {
    if last_raw_keyboard_tick_ms == 0
        || last_raw_keyboard_tick_ms
            <= last_hook_tick_ms.saturating_add(SILENT_UNHOOK_RACE_TOLERANCE_MS)
    {
        return false;
    }
    now_tick_ms.saturating_sub(last_reinstall_tick_ms) >= SILENT_UNHOOK_REINSTALL_COOLDOWN_MS
}

/// Cooldown gate bounding on-summon `WH_KEYBOARD_LL` LIFO chain-priority refreshes.
pub(crate) const fn should_refresh_hook_order(
    now_tick_ms: u64,
    last_reinstall_tick_ms: u64,
) -> bool {
    now_tick_ms.saturating_sub(last_reinstall_tick_ms) >= HOOK_ORDER_REFRESH_COOLDOWN_MS
}

const PASSIVE_RING_CAPACITY: usize = 64;
const PASSIVE_RING_MASK: usize = PASSIVE_RING_CAPACITY - 1;
const PASSIVE_RING_MAX_PUSH_ATTEMPTS: usize = 8;

struct PassiveRingSlot {
    seq: AtomicUsize,
    val: AtomicU64,
}

/// Fixed-capacity MPMC lock-free atomic ring buffer (Vyukov sequence-stamped design) for
/// passive-overlay keystrokes captured inside `WH_KEYBOARD_LL`, guaranteeing zero mutex
/// contention, zero heap allocation, and linearizable safety.
pub(crate) struct LockFreePassiveKeyRing {
    slots: [PassiveRingSlot; PASSIVE_RING_CAPACITY],
    write_idx: AtomicUsize,
    read_idx: AtomicUsize,
}

impl LockFreePassiveKeyRing {
    pub(crate) const fn new() -> Self {
        let mut slots = [const {
            PassiveRingSlot {
                seq: AtomicUsize::new(0),
                val: AtomicU64::new(0),
            }
        }; PASSIVE_RING_CAPACITY];
        let mut i = 0;
        while i < PASSIVE_RING_CAPACITY {
            slots[i] = PassiveRingSlot {
                seq: AtomicUsize::new(i),
                val: AtomicU64::new(0),
            };
            i += 1;
        }
        Self {
            slots,
            write_idx: AtomicUsize::new(0),
            read_idx: AtomicUsize::new(0),
        }
    }

    pub(crate) fn push(&self, ev: PassivePanelKeyEvent) {
        let encoded = ev.to_non_zero_u64();
        let mut pos = self.write_idx.load(Ordering::Relaxed);
        for _ in 0..PASSIVE_RING_MAX_PUSH_ATTEMPTS {
            let slot = &self.slots[pos & PASSIVE_RING_MASK];
            let seq = slot.seq.load(Ordering::Acquire);
            let diff = seq.wrapping_sub(pos) as isize;
            if diff == 0 {
                match self.write_idx.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        slot.val.store(encoded, Ordering::Relaxed);
                        slot.seq.store(pos.wrapping_add(1), Ordering::Release);
                        return;
                    }
                    Err(next) => pos = next,
                }
            } else if diff < 0 {
                let _ = self.pop();
                pos = self.write_idx.load(Ordering::Relaxed);
            } else {
                pos = self.write_idx.load(Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn pop(&self) -> Option<PassivePanelKeyEvent> {
        let mut pos = self.read_idx.load(Ordering::Relaxed);
        loop {
            let slot = &self.slots[pos & PASSIVE_RING_MASK];
            let seq = slot.seq.load(Ordering::Acquire);
            let diff = seq.wrapping_sub(pos.wrapping_add(1)) as isize;
            if diff == 0 {
                match self.read_idx.compare_exchange_weak(
                    pos,
                    pos.wrapping_add(1),
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        let encoded = slot.val.load(Ordering::Relaxed);
                        slot.seq
                            .store(pos.wrapping_add(PASSIVE_RING_CAPACITY), Ordering::Release);
                        return PassivePanelKeyEvent::from_non_zero_u64(encoded);
                    }
                    Err(next) => pos = next,
                }
            } else if diff < 0 {
                return None;
            } else {
                pos = self.read_idx.load(Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn clear(&self) {
        for _ in 0..PASSIVE_RING_CAPACITY {
            if self.pop().is_none() {
                break;
            }
        }
    }
}

static PASSIVE_WAKE_CALLBACK: Mutex<Option<PassiveOverlayWakeupCallback>> = Mutex::new(None);
static HOTKEY_WAKE_CALLBACK: Mutex<Option<PassiveOverlayWakeupCallback>> = Mutex::new(None);
static PASSIVE_WAKE_EVENT_RAW: AtomicUsize = AtomicUsize::new(0);
static PASSIVE_WAKE_THREAD_INIT: OnceLock<()> = OnceLock::new();
static RUNTIME_HOOK_CONTROL_HWND: AtomicUsize = AtomicUsize::new(0);

/// Ensures the background passive-overlay / global-hotkey wakeup relay thread and its Win32
/// auto-reset event exist before any `WH_KEYBOARD_LL` or `WM_HOTKEY` pump runs.
pub(crate) fn ensure_passive_wake_relay() {
    PASSIVE_WAKE_THREAD_INIT.get_or_init(|| {
        // SAFETY: Creates an unnamed auto-reset Win32 event kept alive by the relay thread.
        let Ok(raw_event) = (unsafe { CreateEventW(None, false, false, None) }) else {
            return;
        };
        let raw_addr = raw_event.0 as usize;
        if raw_addr == 0 {
            return;
        }
        PASSIVE_WAKE_EVENT_RAW.store(raw_addr, Ordering::Release);
        let spawned = thread::Builder::new()
            .name("clipboardx-passive-wake".to_owned())
            .spawn(move || {
                let raw_handle =
                    windows::Win32::Foundation::HANDLE(raw_addr as *mut std::ffi::c_void);
                let Some(owned) = OwnedHandle::from_raw(raw_handle) else {
                    return;
                };
                loop {
                    // SAFETY: Blocks at 0% CPU until `signal_passive_wake_lock_free` calls `SetEvent`.
                    let wait = unsafe { WaitForSingleObject(owned.as_raw(), INFINITE) };
                    if wait.0 != 0 {
                        break;
                    }
                    let cb = PASSIVE_WAKE_CALLBACK
                        .lock()
                        .ok()
                        .and_then(|slot| slot.clone())
                        .or_else(|| {
                            HOTKEY_WAKE_CALLBACK
                                .lock()
                                .ok()
                                .and_then(|slot| slot.clone())
                        });
                    if let Some(wake) = cb {
                        wake();
                    }
                }
                let _ = PASSIVE_WAKE_EVENT_RAW.compare_exchange(
                    raw_addr,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            });
        if spawned.is_err() {
            PASSIVE_WAKE_EVENT_RAW.store(0, Ordering::Release);
            let _ = OwnedHandle::from_raw(raw_event);
        }
    });
}

pub(crate) fn set_passive_wake_callback(cb: Option<PassiveOverlayWakeupCallback>) {
    ensure_passive_wake_relay();
    if let Ok(mut slot) = PASSIVE_WAKE_CALLBACK.lock() {
        *slot = cb;
    }
}

pub(crate) fn set_hotkey_wake_callback(cb: Option<PassiveOverlayWakeupCallback>) {
    ensure_passive_wake_relay();
    if let Ok(mut slot) = HOTKEY_WAKE_CALLBACK.lock() {
        *slot = cb;
    }
}

/// Signals the wakeup relay from `WH_KEYBOARD_LL` or `WM_HOTKEY` with zero locks or allocations.
pub(crate) fn signal_passive_wake_lock_free() {
    let raw = PASSIVE_WAKE_EVENT_RAW.load(Ordering::Acquire);
    if raw != 0 {
        let handle = windows::Win32::Foundation::HANDLE(raw as *mut std::ffi::c_void);
        // SAFETY: `handle` is the process-lifetime auto-reset event created by `ensure_passive_wake_relay`.
        unsafe {
            let _ = SetEvent(handle);
        }
    }
}

/// Asynchronously requests the runtime `WH_KEYBOARD_LL` thread to re-anchor itself at the top of
/// Windows' LIFO hook chain ahead of third-party keyboard remapping utilities.
pub(crate) fn request_runtime_hook_chain_refresh() {
    let raw = RUNTIME_HOOK_CONTROL_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: `PostMessageW` is thread-safe and ignores stale HWNDs gracefully without blocking.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_REFRESH_HOOK_ORDER, WPARAM(0), LPARAM(0));
        }
    }
}

/// Tag placed in `KEYBDINPUT::dwExtraInfo` so our hook callback ignores our own synthesized keys.
pub(crate) const CLIPBOARDX_MASK_EXTRA_INFO: usize = 0x4342_584D;
/// Unassigned virtual key used to suppress Start-menu and `Alt` menu-bar focus activation.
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

pub(crate) const WM_POWERBROADCAST_MSG: u32 = 0x0218;
pub(crate) const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
pub(crate) const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

pub(crate) const fn is_power_resume_event(msg: u32, wparam: usize) -> bool {
    msg == WM_POWERBROADCAST_MSG
        && (wparam == PBT_APMRESUMESUSPEND_PARAM || wparam == PBT_APMRESUMEAUTOMATIC_PARAM)
}

/// Classifies `KBDLLHOOKSTRUCT` `(flags, dwExtraInfo)` into hardware, external remapper, or self.
pub(crate) const fn classify_hook_injection(flags_raw: u32, extra_info: usize) -> KeyInjectionKind {
    if extra_info == CLIPBOARDX_MASK_EXTRA_INFO {
        KeyInjectionKind::SelfSynthesized
    } else if (flags_raw & LLKHF_INJECTED.0) != 0 {
        KeyInjectionKind::ExternalInjected
    } else {
        KeyInjectionKind::Hardware
    }
}

/// Normalized keyboard event extracted from a `WH_KEYBOARD_LL` `KBDLLHOOKSTRUCT` notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RawKeyInput {
    pub(crate) vk: u32,
    pub(crate) is_key_down: bool,
    pub(crate) injection: KeyInjectionKind,
    pub(crate) logical_mods: HotkeyModifiers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LowLevelHookAction {
    pub(crate) suppress: bool,
    pub(crate) send_win_mask: bool,
}

pub(crate) trait LowLevelKeyHandler: Send + 'static {
    fn on_key(&mut self, input: RawKeyInput) -> LowLevelHookAction;
    fn on_power_resume(&mut self) {}
}

struct HookThreadState {
    handler: Box<dyn LowLevelKeyHandler>,
    hhook: Option<HHOOK>,
    installed_flag: Arc<AtomicBool>,
    mod_tracker: HookStreamModifierTracker,
    last_hook_tick_ms: u64,
    last_reinstall_tick_ms: u64,
    /// Tick of the most recent physical keyboard `WM_INPUT` observed on the watcher window.
    /// Independent of `WH_KEYBOARD_LL`, so a silently unhooked hook leaves this advancing while
    /// `last_hook_tick_ms` stalls — the only reliable evidence of a missed keystroke.
    last_raw_keyboard_tick_ms: u64,
    /// Set when raw input reports a physical keyboard event whose matching hook callback never
    /// arrived within the race tolerance; consumed by the watchdog tick.
    raw_keyboard_since_hook_tick: bool,
}

thread_local! {
    static THREAD_HOOK_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
}

/// Dedicated Win32 `WH_KEYBOARD_LL` thread that unhooks cleanly via `WM_QUIT` on drop.
pub(crate) struct LowLevelKeyboardHook {
    thread_id: u32,
    installed_flag: Arc<AtomicBool>,
    join_handle: Option<JoinHandle<()>>,
}

impl LowLevelKeyboardHook {
    pub(crate) fn is_installed(&self) -> bool {
        self.installed_flag.load(Ordering::Acquire)
    }

    pub(crate) fn start(
        thread_name: &str,
        watch_power_resume: bool,
        handler: Box<dyn LowLevelKeyHandler>,
    ) -> Result<Self, PlatformError> {
        ensure_win_menu_mask_worker();
        ensure_passive_wake_relay();

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);
        let label = thread_name.to_owned();
        let installed_flag = Arc::new(AtomicBool::new(false));
        let worker_installed = Arc::clone(&installed_flag);

        let handle = thread::Builder::new()
            .name(label.clone())
            .spawn(move || {
                ensure_message_queue();
                let now_ms = current_tick_ms();
                let mut mod_tracker = HookStreamModifierTracker::new();
                mod_tracker.reset_from_hardware(query_physical_modifiers());
                THREAD_HOOK_STATE.with(|cell| {
                    *cell.borrow_mut() = Some(HookThreadState {
                        handler,
                        hhook: None,
                        installed_flag: Arc::clone(&worker_installed),
                        mod_tracker,
                        last_hook_tick_ms: now_ms,
                        last_reinstall_tick_ms: now_ms,
                        last_raw_keyboard_tick_ms: 0,
                        raw_keyboard_since_hook_tick: false,
                    });
                });

                match install_keyboard_hook(ll_keyboard_hook_proc) {
                    Ok(h) => {
                        worker_installed.store(true, Ordering::Release);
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
                        if let Some(hwnd) = power_hwnd {
                            RUNTIME_HOOK_CONTROL_HWND.store(hwnd.0 as usize, Ordering::Release);
                            // Observe physical keyboard input via raw input (WM_INPUT) on the
                            // watcher window so the watchdog can detect a silently unhooked
                            // WH_KEYBOARD_LL without being fooled by mouse-only activity.
                            let rid = RAWINPUTDEVICE {
                                usUsagePage: HID_USAGE_PAGE_GENERIC,
                                usUsage: HID_USAGE_GENERIC_KEYBOARD,
                                dwFlags: RIDEV_INPUTSINK,
                                hwndTarget: hwnd,
                            };
                            // SAFETY: `rid` is a valid RAWINPUTDEVICE for the generic keyboard usage
                            // page; failure is non-fatal (watchdog simply lacks raw-input evidence).
                            let _ = unsafe {
                                RegisterRawInputDevices(&[rid], size_of::<RAWINPUTDEVICE>() as u32)
                            };
                            // SAFETY: Schedules the silent-unhook watchdog timer on `hwnd`.
                            unsafe {
                                let _ = SetTimer(
                                    Some(hwnd),
                                    WATCHDOG_TIMER_ID,
                                    WATCHDOG_TIMER_INTERVAL_MS,
                                    None,
                                );
                            }
                        }
                        // SAFETY: `GetCurrentThreadId` has no preconditions.
                        let tid = unsafe { GetCurrentThreadId() };
                        let _ = ready_tx.send(Ok(tid));

                        run_message_loop();

                        if let Some(hwnd) = power_hwnd {
                            let _ = RUNTIME_HOOK_CONTROL_HWND.compare_exchange(
                                hwnd.0 as usize,
                                0,
                                Ordering::AcqRel,
                                Ordering::Relaxed,
                            );
                            // SAFETY: `hwnd` was created on this thread by `create_power_watcher_window`.
                            unsafe {
                                let _ = KillTimer(Some(hwnd), WATCHDOG_TIMER_ID);
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        worker_installed.store(false, Ordering::Release);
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
                        worker_installed.store(false, Ordering::Release);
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
            installed_flag,
            join_handle: Some(handle),
        })
    }
}

impl Drop for LowLevelKeyboardHook {
    fn drop(&mut self) {
        // SAFETY: `self.thread_id` was captured from the live hook worker thread after its
        // message queue was created via `PeekMessageW`.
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
    // SAFETY: `PeekMessageW` with `PM_NOREMOVE` materializes the thread message queue.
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
    // SAFETY: Registers a hidden 0x0 top-level `WS_POPUP` window on the hook thread so
    // `WM_POWERBROADCAST`, `WM_TIMER`, and `WM_APP_REFRESH_HOOK_ORDER` reach `power_watcher_wndproc`.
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
        let now_ms = current_tick_ms();
        state.handler.on_power_resume();
        state
            .mod_tracker
            .reset_from_hardware(query_physical_modifiers());
        if let Some(old_hook) = state.hhook.take() {
            uninstall_keyboard_hook(old_hook);
        }
        match install_keyboard_hook(ll_keyboard_hook_proc) {
            Ok(new_hook) => {
                state.hhook = Some(new_hook);
                state.last_hook_tick_ms = now_ms;
                state.last_reinstall_tick_ms = now_ms;
                state.installed_flag.store(true, Ordering::Release);
                tracing::debug!("reinstalled Windows WH_KEYBOARD_LL hook after power resume");
            }
            Err(err) => {
                state.installed_flag.store(false, Ordering::Release);
                tracing::warn!(
                    error = %err,
                    "failed to reinstall Windows WH_KEYBOARD_LL hook after power resume"
                );
            }
        }
    });
}

/// Zero-gap LIFO top-of-chain re-anchor: installs `new_hook` BEFORE unhooking `old_hook` so no
/// keystroke is ever missed and any active summon-key `swallowed_vks` latch remains intact.
fn refresh_hook_order_if_cooled_down() {
    let now_ms = current_tick_ms();
    THREAD_HOOK_STATE.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(state) = borrow.as_mut() else {
            return;
        };
        if !should_refresh_hook_order(now_ms, state.last_reinstall_tick_ms) {
            return;
        }
        if let Ok(new_hook) = install_keyboard_hook(ll_keyboard_hook_proc) {
            let prev = state.hhook.replace(new_hook);
            state.last_reinstall_tick_ms = now_ms;
            state.installed_flag.store(true, Ordering::Release);
            if let Some(old_hook) = prev {
                uninstall_keyboard_hook(old_hook);
            }
        }
    });
}

/// Returns `true` when a `WM_INPUT` packet describes a physical keyboard event (not mouse/HID
/// noise and not an injected key such as ClipboardX's own synthesized Ctrl+V or Alt-mask).
/// Pure decision over the packet type and keyboard flags for deterministic unit testing.
pub(crate) const fn is_physical_keyboard_raw_input(raw_type: u32, vkey: u16, flags: u16) -> bool {
    // RI_KEY_MAKE / RI_KEY_BREAK (bit 0) both represent real physical keyboard activity; only
    // the overrun sentinel (0xFF make code), empty vkey, and injected flag are filtered out.
    const KEYBOARD_OVERRUN_MAKE_CODE: u16 = 0xFF;
    const LLKHF_INJECTED: u32 = 0x10;
    raw_type == RIM_TYPEKEYBOARD.0
        && vkey != 0
        && (flags & KEYBOARD_OVERRUN_MAKE_CODE) != KEYBOARD_OVERRUN_MAKE_CODE
        && (flags as u32 & LLKHF_INJECTED) == 0
}

/// Handles `WM_INPUT` on the watcher window: records physical keyboard activity independent of
/// the low-level hook so the watchdog can tell a live-but-idle hook from a silently removed one.
unsafe fn handle_raw_keyboard_input(lparam: LPARAM) -> bool {
    let mut raw = RAWINPUT::default();
    let mut size = size_of::<RAWINPUT>() as u32;
    // SAFETY: `raw` is a valid writable RAWINPUT buffer of `size` bytes and `lparam` is the
    // HRAWINPUT handle supplied by WM_INPUT.
    let read = unsafe {
        GetRawInputData(
            HRAWINPUT(lparam.0 as *mut core::ffi::c_void),
            RID_INPUT,
            Some((&mut raw as *mut RAWINPUT).cast::<core::ffi::c_void>()),
            &mut size,
            size_of::<RAWINPUTHEADER>() as u32,
        )
    };
    if read == u32::MAX || read == 0 {
        return false;
    }
    // SAFETY: `raw.header.dwType` discriminates the active union variant; only read `keyboard`
    // when the packet is a keyboard report.
    let (vkey, flags) = unsafe { (raw.data.keyboard.VKey, raw.data.keyboard.Flags) };
    is_physical_keyboard_raw_input(raw.header.dwType, vkey, flags)
}

fn check_silent_unhook_watchdog() {
    let now_ms = current_tick_ms();
    THREAD_HOOK_STATE.with(|cell| {
        let Ok(mut borrow) = cell.try_borrow_mut() else {
            return;
        };
        let Some(state) = borrow.as_mut() else {
            return;
        };
        let raw_evidence = if state.raw_keyboard_since_hook_tick {
            state.last_raw_keyboard_tick_ms
        } else {
            0
        };
        if !should_reinstall_silently_unhooked(
            raw_evidence,
            now_ms,
            state.last_hook_tick_ms,
            state.last_reinstall_tick_ms,
        ) {
            // Consume stale evidence so a key already served by the hook does not accumulate.
            state.raw_keyboard_since_hook_tick = false;
            return;
        }
        state.raw_keyboard_since_hook_tick = false;
        state.handler.on_power_resume();
        state
            .mod_tracker
            .reset_from_hardware(query_physical_modifiers());
        if let Some(old_hook) = state.hhook.take() {
            uninstall_keyboard_hook(old_hook);
        }
        match install_keyboard_hook(ll_keyboard_hook_proc) {
            Ok(new_hook) => {
                state.hhook = Some(new_hook);
                state.last_hook_tick_ms = now_ms;
                state.last_reinstall_tick_ms = now_ms;
                state.installed_flag.store(true, Ordering::Release);
                tracing::warn!(
                    "reinstalled Windows WH_KEYBOARD_LL hook after silent OS unhook detection"
                );
            }
            Err(err) => {
                state.installed_flag.store(false, Ordering::Release);
                tracing::warn!(
                    error = %err,
                    "failed to reinstall silently unhooked Windows WH_KEYBOARD_LL"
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
    } else if msg == WM_TIMER && wparam.0 == WATCHDOG_TIMER_ID {
        check_silent_unhook_watchdog();
    } else if msg == WM_INPUT {
        // SAFETY: WM_INPUT lparam is the HRAWINPUT handle owned by the message.
        if unsafe { handle_raw_keyboard_input(lparam) } {
            let now_ms = current_tick_ms();
            THREAD_HOOK_STATE.with(|cell| {
                if let Ok(mut borrow) = cell.try_borrow_mut()
                    && let Some(state) = borrow.as_mut()
                {
                    state.last_raw_keyboard_tick_ms = now_ms;
                    state.raw_keyboard_since_hook_tick = true;
                }
            });
        }
        return LRESULT(0);
    } else if msg == WM_APP_REFRESH_HOOK_ORDER {
        refresh_hook_order_if_cooled_down();
        return LRESULT(0);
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
        // SAFETY: Dispatches window messages to our hidden `WndProc`.
        unsafe {
            let _ = DispatchMessageW(&msg);
        }
    }
}

fn parse_raw_hook_packet(wparam: WPARAM, lparam: LPARAM) -> Option<(u32, bool, KeyInjectionKind)> {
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
    Some((
        kb.vkCode,
        is_key_down,
        classify_hook_injection(kb.flags.0, kb.dwExtraInfo),
    ))
}

pub(crate) fn query_physical_modifiers() -> HotkeyModifiers {
    HotkeyModifiers {
        ctrl: is_vk_down(i32::from(VK_CONTROL.0)),
        alt: is_vk_down(i32::from(VK_MENU.0)),
        shift: is_vk_down(i32::from(VK_SHIFT.0)),
        meta: is_vk_down(i32::from(VK_LWIN.0)) || is_vk_down(i32::from(VK_RWIN.0)),
    }
}

static MASK_TX: OnceLock<mpsc::SyncSender<()>> = OnceLock::new();

fn ensure_win_menu_mask_worker() -> &'static mpsc::SyncSender<()> {
    MASK_TX.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<()>(8);
        let _ = thread::Builder::new()
            .name("clipboardx-win-mask".to_owned())
            .spawn(move || {
                while rx.recv().is_ok() {
                    send_win_menu_mask();
                }
            });
        tx
    })
}

fn schedule_win_menu_mask() {
    if let Some(tx) = MASK_TX.get() {
        let _ = tx.try_send(());
    }
}

fn build_win_menu_mask_inputs() -> [INPUT; 2] {
    [
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(VK_WIN_MASK),
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: CLIPBOARDX_MASK_EXTRA_INFO,
                },
            },
        },
        INPUT {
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
        },
    ]
}

static MENU_MASK_SEND_FAILURES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn send_win_menu_mask() {
    let inputs = build_win_menu_mask_inputs();
    let expected = inputs.len() as u32;
    // SAFETY: `inputs` is a fully initialized paired `[KEYDOWN, KEYUP]` `INPUT_KEYBOARD` stack
    // array tagged with `CLIPBOARDX_MASK_EXTRA_INFO` so our hook passes it through while reliably
    // disarming Windows Start-menu and `Alt` (`SC_KEYMENU`) activation on modifier release.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent < expected {
        let failures = MENU_MASK_SEND_FAILURES.fetch_add(1, Ordering::Relaxed) + 1;
        tracing::debug!(
            sent,
            expected,
            failures,
            "Win32 SendInput did not inject full menu-mask sequence"
        );
    }
}

unsafe extern "system" fn ll_keyboard_hook_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code == HC_ACTION as i32
        && let Some((vk, is_key_down, injection)) = parse_raw_hook_packet(wparam, lparam)
        && !injection.is_self_synthesized()
    {
        let hw_mods = query_physical_modifiers();
        let now_ms = current_tick_ms();
        let action = THREAD_HOOK_STATE.with(|cell| {
            let Ok(mut borrow) = cell.try_borrow_mut() else {
                return None;
            };
            let state = borrow.as_mut()?;
            state.last_hook_tick_ms = now_ms;
            let logical_mods = state
                .mod_tracker
                .observe_key(vk, is_key_down, injection, hw_mods);
            Some(state.handler.on_key(RawKeyInput {
                vk,
                is_key_down,
                injection,
                logical_mods,
            }))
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
    // SAFETY: Creates a 0x0 top-level `WS_EX_TOOLWINDOW | WS_POPUP` window on the pump thread.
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
/// alongside immediate zero-latency wakeup signaling on `WM_HOTKEY`.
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
        ensure_passive_wake_relay();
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
                    let is_wm_hotkey = msg.message == WM_HOTKEY;
                    // SAFETY: Translates and dispatches window messages to their target `WndProc`.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if is_wm_hotkey {
                        signal_passive_wake_lock_free();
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
            // SAFETY: `self.thread_id` belongs to our live message-pump worker thread.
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

const VK_BACK_U32: u32 = 0x08;
const VK_TAB_U32: u32 = 0x09;
const VK_RETURN_U32: u32 = 0x0D;
const VK_SHIFT_U32: u32 = 0x10;
const VK_CONTROL_U32: u32 = 0x11;
const VK_MENU_U32: u32 = 0x12;
const VK_CAPITAL_U32: u32 = 0x14;
pub(crate) const VK_ESCAPE_U32: u32 = 0x1B;
const VK_SPACE_U32: u32 = 0x20;
const VK_PRIOR_U32: u32 = 0x21;
const VK_NEXT_U32: u32 = 0x22;
const VK_END_U32: u32 = 0x23;
const VK_HOME_U32: u32 = 0x24;
const VK_LEFT_U32: u32 = 0x25;
const VK_UP_U32: u32 = 0x26;
const VK_RIGHT_U32: u32 = 0x27;
const VK_DOWN_U32: u32 = 0x28;
const VK_INSERT_U32: u32 = 0x2D;
pub(crate) const VK_DELETE_U32: u32 = 0x2E;
const VK_LWIN_U32: u32 = 0x5B;
const VK_RWIN_U32: u32 = 0x5C;
pub(crate) const VK_F1_U32: u32 = 0x70;
pub(crate) const VK_F12_U32: u32 = 0x7B;
const VK_LSHIFT_U32: u32 = 0xA0;
const VK_RSHIFT_U32: u32 = 0xA1;
const VK_LCONTROL_U32: u32 = 0xA2;
const VK_RCONTROL_U32: u32 = 0xA3;
const VK_LMENU_U32: u32 = 0xA4;
const VK_RMENU_U32: u32 = 0xA5;
const VK_OEM_1_U32: u32 = 0xBA;
const VK_OEM_PLUS_U32: u32 = 0xBB;
const VK_OEM_COMMA_U32: u32 = 0xBC;
const VK_OEM_MINUS_U32: u32 = 0xBD;
const VK_OEM_PERIOD_U32: u32 = 0xBE;
const VK_OEM_2_U32: u32 = 0xBF;
const VK_OEM_3_U32: u32 = 0xC0;
const VK_OEM_4_U32: u32 = 0xDB;
const VK_OEM_5_U32: u32 = 0xDC;
const VK_OEM_6_U32: u32 = 0xDD;
const VK_OEM_7_U32: u32 = 0xDE;

pub(crate) const fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT_U32
            | VK_CONTROL_U32
            | VK_MENU_U32
            | VK_CAPITAL_U32
            | VK_LWIN_U32
            | VK_RWIN_U32
            | VK_LSHIFT_U32
            | VK_RSHIFT_U32
            | VK_LCONTROL_U32
            | VK_RCONTROL_U32
            | VK_LMENU_U32
            | VK_RMENU_U32
    )
}

pub(crate) fn format_canonical_hotkey(mods: HotkeyModifiers, canonical_key: &str) -> String {
    let mut parts = Vec::with_capacity(5);
    if mods.ctrl {
        parts.push("Ctrl");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.shift {
        parts.push("Shift");
    }
    if mods.meta {
        parts.push("Win");
    }
    parts.push(canonical_key);
    parts.join("+")
}

pub(crate) fn vk_to_canonical_key(vk: u32) -> Option<&'static str> {
    match vk {
        0x41 => Some("A"),
        0x42 => Some("B"),
        0x43 => Some("C"),
        0x44 => Some("D"),
        0x45 => Some("E"),
        0x46 => Some("F"),
        0x47 => Some("G"),
        0x48 => Some("H"),
        0x49 => Some("I"),
        0x4A => Some("J"),
        0x4B => Some("K"),
        0x4C => Some("L"),
        0x4D => Some("M"),
        0x4E => Some("N"),
        0x4F => Some("O"),
        0x50 => Some("P"),
        0x51 => Some("Q"),
        0x52 => Some("R"),
        0x53 => Some("S"),
        0x54 => Some("T"),
        0x55 => Some("U"),
        0x56 => Some("V"),
        0x57 => Some("W"),
        0x58 => Some("X"),
        0x59 => Some("Y"),
        0x5A => Some("Z"),
        0x30 => Some("0"),
        0x31 => Some("1"),
        0x32 => Some("2"),
        0x33 => Some("3"),
        0x34 => Some("4"),
        0x35 => Some("5"),
        0x36 => Some("6"),
        0x37 => Some("7"),
        0x38 => Some("8"),
        0x39 => Some("9"),
        0x70 => Some("F1"),
        0x71 => Some("F2"),
        0x72 => Some("F3"),
        0x73 => Some("F4"),
        0x74 => Some("F5"),
        0x75 => Some("F6"),
        0x76 => Some("F7"),
        0x77 => Some("F8"),
        0x78 => Some("F9"),
        0x79 => Some("F10"),
        0x7A => Some("F11"),
        0x7B => Some("F12"),
        VK_SPACE_U32 => Some("Space"),
        VK_TAB_U32 => Some("Tab"),
        VK_RETURN_U32 => Some("Enter"),
        VK_BACK_U32 => Some("Backspace"),
        VK_INSERT_U32 => Some("Insert"),
        VK_DELETE_U32 => Some("Delete"),
        VK_HOME_U32 => Some("Home"),
        VK_END_U32 => Some("End"),
        VK_PRIOR_U32 => Some("PageUp"),
        VK_NEXT_U32 => Some("PageDown"),
        VK_UP_U32 => Some("Up"),
        VK_DOWN_U32 => Some("Down"),
        VK_LEFT_U32 => Some("Left"),
        VK_RIGHT_U32 => Some("Right"),
        VK_OEM_5_U32 => Some("\\"),
        VK_OEM_3_U32 => Some("`"),
        VK_OEM_MINUS_U32 => Some("-"),
        VK_OEM_PLUS_U32 => Some("="),
        VK_OEM_4_U32 => Some("["),
        VK_OEM_6_U32 => Some("]"),
        VK_OEM_1_U32 => Some(";"),
        VK_OEM_7_U32 => Some("'"),
        VK_OEM_COMMA_U32 => Some(","),
        VK_OEM_PERIOD_U32 => Some("."),
        VK_OEM_2_U32 => Some("/"),
        _ => None,
    }
}

pub(crate) fn vk_to_panel_key(vk: u32) -> Option<&'static str> {
    if vk == VK_ESCAPE_U32 {
        Some("Escape")
    } else {
        vk_to_canonical_key(vk)
    }
}

fn make_keyboard_input_with_flags(vk: VIRTUAL_KEY, key_up: bool, extended: bool) -> INPUT {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if key_up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: CLIPBOARDX_MASK_EXTRA_INFO,
            },
        },
    }
}

fn make_keyboard_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
    make_keyboard_input_with_flags(vk, key_up, false)
}

fn sample_held_modifier_keys() -> HeldModifierKeys {
    HeldModifierKeys {
        left_ctrl: is_vk_down(i32::from(VK_LCONTROL.0)),
        right_ctrl: is_vk_down(i32::from(VK_RCONTROL.0)),
        left_shift: is_vk_down(i32::from(VK_LSHIFT.0)),
        right_shift: is_vk_down(i32::from(VK_RSHIFT.0)),
        left_alt: is_vk_down(i32::from(VK_LMENU.0)),
        right_alt: is_vk_down(i32::from(VK_RMENU.0)),
        left_meta: is_vk_down(i32::from(VK_LWIN.0)),
        right_meta: is_vk_down(i32::from(VK_RWIN.0)),
    }
}

fn chord_key_to_win32_vk(key: ChordKey) -> (VIRTUAL_KEY, bool) {
    match key {
        ChordKey::LeftCtrl => (VK_LCONTROL, false),
        ChordKey::RightCtrl => (VK_RCONTROL, true),
        ChordKey::LeftShift => (VK_LSHIFT, false),
        ChordKey::RightShift => (VK_RSHIFT, false),
        ChordKey::LeftAlt => (VK_LMENU, false),
        ChordKey::RightAlt => (VK_RMENU, true),
        ChordKey::LeftMeta => (VK_LWIN, true),
        ChordKey::RightMeta => (VK_RWIN, true),
        ChordKey::KeyV => (VK_V, false),
    }
}

fn build_paste_inputs_for_state(shortcut: PasteShortcut, held: HeldModifierKeys) -> Vec<INPUT> {
    plan_modifier_aware_paste_steps(shortcut, held)
        .into_iter()
        .map(|step| {
            let (vk, extended) = chord_key_to_win32_vk(step.key);
            make_keyboard_input_with_flags(vk, !step.press, extended)
        })
        .collect()
}

fn build_key_tap_inputs(key: SimulatedKey) -> [INPUT; 2] {
    let vk = match key {
        SimulatedKey::Tab => VK_TAB,
        SimulatedKey::Enter => VK_RETURN,
    };
    [
        make_keyboard_input(vk, false),
        make_keyboard_input(vk, true),
    ]
}

/// Synthesizes an atomic modifier-preserving Win32 `Ctrl+V` or `Ctrl+Shift+V` paste chord via
/// `SendInput`, temporarily releasing conflicting held modifiers and restoring them afterward so
/// physically held hotkey chords (such as `Ctrl+Shift+G`) stay armed across consecutive taps.
pub(crate) fn send_native_paste_chord(shortcut: PasteShortcut) -> Result<(), PlatformError> {
    let inputs = build_paste_inputs_for_state(shortcut, sample_held_modifier_keys());
    // SAFETY: `inputs` is a contiguous slice of initialized `INPUT_KEYBOARD` structs.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(PlatformError::InputSimulation(format!(
            "SendInput({shortcut:?}) injected {sent}/{} events",
            inputs.len()
        )));
    }
    Ok(())
}

/// Synthesizes an atomic Win32 `Tab` or `Enter` key tap via `SendInput`.
pub(crate) fn send_native_key_tap(key: SimulatedKey) -> Result<(), PlatformError> {
    let inputs = build_key_tap_inputs(key);
    // SAFETY: `inputs` is a fully initialized 2-element `INPUT_KEYBOARD` stack array.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(PlatformError::InputSimulation(format!(
            "SendInput({key:?}) injected {sent}/{} events",
            inputs.len()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod send_input_tests {
    use super::*;

    #[test]
    fn classify_hook_injection_separates_hardware_external_remapper_and_self_tags() {
        assert_eq!(classify_hook_injection(0, 0), KeyInjectionKind::Hardware);
        assert_eq!(
            classify_hook_injection(LLKHF_INJECTED.0, 0),
            KeyInjectionKind::ExternalInjected
        );
        assert_eq!(
            classify_hook_injection(LLKHF_INJECTED.0, CLIPBOARDX_MASK_EXTRA_INFO),
            KeyInjectionKind::SelfSynthesized
        );
        assert!(!should_refresh_hook_order(2_000, 500));
        assert!(should_refresh_hook_order(3_100, 500));
    }

    #[test]
    fn native_ctrl_v_input_batch_is_atomic_and_uses_vk_codes() {
        let inputs =
            build_paste_inputs_for_state(PasteShortcut::PrimaryV, HeldModifierKeys::default());
        assert_eq!(inputs.len(), 4);
        // SAFETY: `build_paste_inputs_for_state` initializes all entries as `INPUT_KEYBOARD` (`ki`).
        unsafe {
            for input in &inputs {
                assert_eq!(input.Anonymous.ki.dwExtraInfo, CLIPBOARDX_MASK_EXTRA_INFO);
            }
            assert_eq!(inputs[0].Anonymous.ki.wVk, VK_LCONTROL);
            assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
            assert_eq!(inputs[1].Anonymous.ki.wVk, VK_V);
            assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
            assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
            assert_eq!(inputs[2].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(inputs[3].Anonymous.ki.wVk, VK_LCONTROL);
            assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        }
    }

    #[test]
    fn native_ctrl_shift_v_input_batch_releases_modifiers_in_reverse_order() {
        let inputs =
            build_paste_inputs_for_state(PasteShortcut::CtrlShiftV, HeldModifierKeys::default());
        assert_eq!(inputs.len(), 6);
        // SAFETY: `build_paste_inputs_for_state` initializes all entries as `INPUT_KEYBOARD` (`ki`).
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wVk, VK_LCONTROL);
            assert_eq!(inputs[1].Anonymous.ki.wVk, VK_LSHIFT);
            assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
            assert_eq!(inputs[3].Anonymous.ki.wVk, VK_V);
            assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(inputs[4].Anonymous.ki.wVk, VK_LSHIFT);
            assert_eq!(inputs[4].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(inputs[5].Anonymous.ki.wVk, VK_LCONTROL);
            assert_eq!(inputs[5].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        }
    }

    #[test]
    fn native_key_tap_and_win_menu_mask_batches_carry_self_extra_info_tag() {
        for (key, expected_vk) in [
            (SimulatedKey::Tab, VK_TAB),
            (SimulatedKey::Enter, VK_RETURN),
        ] {
            let inputs = build_key_tap_inputs(key);
            // SAFETY: `build_key_tap_inputs` initializes both entries as `INPUT_KEYBOARD`.
            unsafe {
                assert_eq!(inputs[0].Anonymous.ki.wVk, expected_vk);
                assert_eq!(
                    inputs[0].Anonymous.ki.dwExtraInfo,
                    CLIPBOARDX_MASK_EXTRA_INFO
                );
                assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            }
        }
        let mask = build_win_menu_mask_inputs();
        // SAFETY: `build_win_menu_mask_inputs` initializes both entries as `INPUT_KEYBOARD`.
        unsafe {
            assert_eq!(mask[0].Anonymous.ki.wVk, VIRTUAL_KEY(VK_WIN_MASK));
            assert_eq!(mask[0].Anonymous.ki.dwExtraInfo, CLIPBOARDX_MASK_EXTRA_INFO);
            assert_eq!(mask[1].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
        }
    }

    #[test]
    fn property_lock_free_passive_key_ring_roundtrips_fifo_and_handles_mpmc_concurrency() {
        let ring = Arc::new(LockFreePassiveKeyRing::new());
        assert_eq!(ring.pop(), None);

        let sample = [
            PassivePanelKeyEvent::Action(cbx_model::ShortcutAction::SelectNext),
            PassivePanelKeyEvent::Action(cbx_model::ShortcutAction::QuickPasteIndex(3)),
            PassivePanelKeyEvent::TypeToSearch('a'),
            PassivePanelKeyEvent::TypeToSearch('中'),
        ];
        for ev in sample {
            ring.push(ev);
        }
        for expected in sample {
            assert_eq!(ring.pop(), Some(expected));
        }
        assert_eq!(ring.pop(), None);

        let done = Arc::new(AtomicBool::new(false));
        let mut producers = Vec::new();
        for tid in 0..4u32 {
            let r = Arc::clone(&ring);
            producers.push(thread::spawn(move || {
                for step in 0..300u32 {
                    let ch = char::from_u32(('a' as u32) + ((tid + step) % 26)).unwrap_or('a');
                    r.push(PassivePanelKeyEvent::TypeToSearch(ch));
                }
            }));
        }
        let r_clear = Arc::clone(&ring);
        let d_clear = Arc::clone(&done);
        let clearer = thread::spawn(move || {
            while !d_clear.load(Ordering::Acquire) {
                r_clear.clear();
                thread::yield_now();
            }
        });
        for handle in producers {
            assert!(handle.join().is_ok());
        }
        done.store(true, Ordering::Release);
        assert!(clearer.join().is_ok());
        ring.clear();
        assert_eq!(ring.pop(), None);
    }

    #[test]
    fn counterexample_silent_unhook_watchdog_requires_missed_physical_key_and_cooldown() {
        // No physical keyboard evidence at all (e.g. only mouse activity) -> never reinstall.
        assert!(!should_reinstall_silently_unhooked(0, 50_000, 1_000, 0));
        // Raw keyboard event arrived while the hook was still serving keys -> hook is alive.
        assert!(!should_reinstall_silently_unhooked(
            49_000, 50_000, 48_900, 0
        ));
        // Raw key within the race tolerance of the hook callback -> still alive (delivery order).
        assert!(!should_reinstall_silently_unhooked(
            49_000, 50_000, 48_900, 0
        ));
        assert!(!should_reinstall_silently_unhooked(
            49_000, 50_000, 48_800, 0
        ));
        // Cooldown not yet elapsed -> defer.
        assert!(!should_reinstall_silently_unhooked(
            49_000, 50_000, 47_000, 45_000
        ));
        // Physical key arrived clearly after the last hook callback and cooldown elapsed -> repair.
        assert!(should_reinstall_silently_unhooked(
            49_000, 50_000, 47_000, 30_000
        ));
    }

    #[test]
    fn counterexample_raw_input_filter_ignores_mouse_injected_and_overrun_packets() {
        // Physical keyboard make/break on the keyboard usage page counts as evidence.
        assert!(is_physical_keyboard_raw_input(RIM_TYPEKEYBOARD.0, 0x41, 0));
        assert!(is_physical_keyboard_raw_input(
            RIM_TYPEKEYBOARD.0,
            0x41,
            0x01
        ));
        // Mouse packets (dwType == 0) never count as keyboard activity.
        assert!(!is_physical_keyboard_raw_input(0, 0, 0));
        // Injected keystrokes (LLKHF_INJECTED = 0x10), e.g. our own Ctrl+V synthesis, are ignored.
        assert!(!is_physical_keyboard_raw_input(
            RIM_TYPEKEYBOARD.0,
            0x56,
            0x10
        ));
        // Overrun sentinel make code (0xFF) and empty vkey are ignored.
        assert!(!is_physical_keyboard_raw_input(
            RIM_TYPEKEYBOARD.0,
            0x41,
            0xFF
        ));
        assert!(!is_physical_keyboard_raw_input(RIM_TYPEKEYBOARD.0, 0, 0));
    }

    #[test]
    fn counterexample_issue69_win32_send_input_preserves_held_ctrl_shift_for_repeated_queue_taps() {
        let held = HeldModifierKeys {
            left_ctrl: true,
            left_shift: true,
            ..HeldModifierKeys::default()
        };
        let inputs = build_paste_inputs_for_state(PasteShortcut::PrimaryV, held);
        assert_eq!(inputs.len(), 4);
        // SAFETY: `build_paste_inputs_for_state` initializes every `INPUT` entry as `INPUT_KEYBOARD`.
        unsafe {
            assert_eq!(inputs[0].Anonymous.ki.wVk, VK_LSHIFT);
            assert_eq!(inputs[0].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(inputs[1].Anonymous.ki.wVk, VK_V);
            assert_eq!(inputs[1].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
            assert_eq!(inputs[2].Anonymous.ki.wVk, VK_V);
            assert_eq!(inputs[2].Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(inputs[3].Anonymous.ki.wVk, VK_LSHIFT);
            assert_eq!(inputs[3].Anonymous.ki.dwFlags, KEYBD_EVENT_FLAGS(0));
            for inp in &inputs {
                assert_ne!(
                    inp.Anonymous.ki.wVk, VK_LCONTROL,
                    "held LCONTROL must never be released by SendInput while user keeps Ctrl+Shift held"
                );
            }
        }
    }
}
