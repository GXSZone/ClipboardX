//! Windows `WH_KEYBOARD_LL` low-level keyboard hook for `Win+*` system-reserved shortcut override
//! (such as `Win+V`), with security-key exclusion (`Win+L`, `Ctrl+Alt+Delete`), Start-menu mask
//! keyup injection, and automatic hook reinstallation on power resume.

use std::time::{Duration, Instant};

use cbx_model::HotkeyEventKind;

const VK_DELETE: u32 = 0x2E;
const VK_L: u32 = 0x4C;
const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_CAPITAL: u32 = 0x14;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;

/// TTL after which a swallowed virtual key without a matching `KEYUP` self-evicts (e.g. UAC prompt).
const SWALLOWED_VK_TTL: Duration = Duration::from_secs(3);

const WM_POWERBROADCAST_MSG: u32 = 0x0218;
const PBT_APMRESUMESUSPEND_PARAM: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC_PARAM: usize = 0x0012;

pub const fn is_power_resume_event(msg: u32, wparam: usize) -> bool {
    msg == WM_POWERBROADCAST_MSG
        && (wparam == PBT_APMRESUMESUSPEND_PARAM || wparam == PBT_APMRESUMEAUTOMATIC_PARAM)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookBinding {
    pub pressed_event: HotkeyEventKind,
    pub released_event: Option<HotkeyEventKind>,
    pub modifiers: HookModifiers,
    pub vk: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawKeyInput {
    pub vk: u32,
    pub is_key_down: bool,
    pub is_injected_self: bool,
    pub physical_mods: HookModifiers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookDecision {
    pub suppress: bool,
    pub send_win_mask: bool,
    pub emit: Option<HotkeyEventKind>,
}

impl HookDecision {
    const PASS: Self = Self {
        suppress: false,
        send_win_mask: false,
        emit: None,
    };
}

/// Never intercept Windows security-reserved chords (`Win+L` or `Ctrl+Alt+Delete`).
pub const fn is_reserved_system_key(mods: HookModifiers, vk: u32) -> bool {
    (mods.meta && vk == VK_L) || (mods.ctrl && mods.alt && vk == VK_DELETE)
}

const fn is_modifier_vk(vk: u32) -> bool {
    matches!(
        vk,
        VK_SHIFT
            | VK_CONTROL
            | VK_MENU
            | VK_CAPITAL
            | VK_LWIN
            | VK_RWIN
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_LMENU
            | VK_RMENU
    )
}

#[derive(Debug, Clone)]
pub struct HookDecisionEngine {
    bindings: Vec<HookBinding>,
    swallowed_vks: Vec<(u32, Instant, Option<HotkeyEventKind>)>,
}

impl HookDecisionEngine {
    pub fn new(bindings: Vec<HookBinding>) -> Self {
        Self {
            bindings,
            swallowed_vks: Vec::new(),
        }
    }

    pub fn reset_latched_state(&mut self) {
        self.swallowed_vks.clear();
    }

    pub fn process_at(&mut self, input: RawKeyInput, now: Instant) -> HookDecision {
        if input.is_injected_self {
            return HookDecision::PASS;
        }
        self.swallowed_vks
            .retain(|(_, since, _)| now.saturating_duration_since(*since) < SWALLOWED_VK_TTL);

        if is_reserved_system_key(input.physical_mods, input.vk) {
            return HookDecision::PASS;
        }

        if !input.is_key_down {
            if let Some(pos) = self
                .swallowed_vks
                .iter()
                .position(|&(vk, _, _)| vk == input.vk)
            {
                let (_, _, released) = self.swallowed_vks.swap_remove(pos);
                return HookDecision {
                    suppress: true,
                    send_win_mask: false,
                    emit: released,
                };
            }
            return HookDecision::PASS;
        }

        if is_modifier_vk(input.vk) {
            return HookDecision::PASS;
        }

        let Some(binding) = self
            .bindings
            .iter()
            .find(|b| b.vk == input.vk && b.modifiers == input.physical_mods)
        else {
            return HookDecision::PASS;
        };

        if let Some((_, since, _)) = self
            .swallowed_vks
            .iter_mut()
            .find(|(vk, _, _)| *vk == input.vk)
        {
            *since = now;
            return HookDecision {
                suppress: true,
                send_win_mask: false,
                emit: None,
            };
        }

        self.swallowed_vks
            .push((input.vk, now, binding.released_event));
        HookDecision {
            suppress: true,
            send_win_mask: binding.modifiers.meta,
            emit: Some(binding.pressed_event),
        }
    }
}

#[cfg(windows)]
pub mod runtime {
    use std::cell::RefCell;
    use std::mem::size_of;
    use std::sync::OnceLock;
    use std::sync::mpsc::{self, SyncSender};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    use cbx_model::PlatformError;
    use cbx_plat_input::HotkeyCallback;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput,
        VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW,
        PostThreadMessageW, RegisterClassW, SetWindowsHookExW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
        WINDOW_EX_STYLE, WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
        WS_POPUP,
    };
    use windows::core::PCWSTR;

    use super::{
        HookBinding, HookDecisionEngine, HookModifiers, RawKeyInput, is_power_resume_event,
    };

    const MASK_EXTRA_INFO: usize = 0x4342_584D;
    const VK_WIN_MASK: u16 = 0xE8;
    const POWER_WATCHER_CLASS_UTF16: &[u16] = &[
        b'C' as u16,
        b'b' as u16,
        b'x' as u16,
        b'H' as u16,
        b'o' as u16,
        b'o' as u16,
        b'k' as u16,
        b'P' as u16,
        b'w' as u16,
        b'r' as u16,
        0,
    ];

    struct HookThreadState {
        engine: HookDecisionEngine,
        callback: HotkeyCallback,
        hhook: Option<HHOOK>,
    }

    thread_local! {
        static HOOK_STATE: RefCell<Option<HookThreadState>> = const { RefCell::new(None) };
    }

    pub struct WinLlHookGuard {
        thread_id: u32,
        join_handle: Option<JoinHandle<()>>,
    }

    impl Drop for WinLlHookGuard {
        fn drop(&mut self) {
            // SAFETY: `thread_id` owns a Win32 message queue initialized before publishing readiness.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }
    }

    pub fn start_ll_hook(
        bindings: Vec<HookBinding>,
        callback: HotkeyCallback,
    ) -> Result<WinLlHookGuard, PlatformError> {
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<u32, String>>(1);

        let handle = thread::Builder::new()
            .name("cbx-win-ll-hotkey".to_owned())
            .spawn(move || {
                let mut msg = MSG::default();
                // SAFETY: Forces creation of the thread message queue before publishing `tid`.
                unsafe {
                    let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                }
                HOOK_STATE.with(|cell| {
                    *cell.borrow_mut() = Some(HookThreadState {
                        engine: HookDecisionEngine::new(bindings),
                        callback,
                        hhook: None,
                    });
                });

                // SAFETY: Installs a `WH_KEYBOARD_LL` callback serviced by this thread's loop.
                match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(runtime_hook_proc), None, 0) }
                {
                    Ok(hhook) => {
                        HOOK_STATE.with(|cell| {
                            if let Some(state) = cell.borrow_mut().as_mut() {
                                state.hhook = Some(hhook);
                            }
                        });
                        let power_hwnd = create_power_watcher_window();
                        // SAFETY: `GetCurrentThreadId` has no preconditions.
                        let tid = unsafe { GetCurrentThreadId() };
                        let _ = ready_tx.send(Ok(tid));

                        loop {
                            // SAFETY: Blocks until a message or `WM_QUIT` arrives for this thread.
                            let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                            if res.0 <= 0 {
                                break;
                            }
                            // SAFETY: Dispatches messages (including `WM_POWERBROADCAST`).
                            unsafe {
                                let _ = DispatchMessageW(&msg);
                            }
                        }

                        if let Some(hwnd) = power_hwnd {
                            // SAFETY: `hwnd` was created on this thread.
                            unsafe {
                                let _ = DestroyWindow(hwnd);
                            }
                        }
                        let active = HOOK_STATE
                            .with(|cell| cell.borrow_mut().take().and_then(|mut s| s.hhook.take()));
                        if let Some(h) = active {
                            // SAFETY: Unhooks once on the owning thread.
                            unsafe {
                                let _ = UnhookWindowsHookEx(h);
                            }
                        }
                    }
                    Err(err) => {
                        HOOK_STATE.with(|cell| {
                            *cell.borrow_mut() = None;
                        });
                        let _ = ready_tx.send(Err(format!("SetWindowsHookExW failed: {err}")));
                    }
                }
            })
            .map_err(|err| PlatformError::Hotkey(format!("spawn ll hotkey hook failed: {err}")))?;

        let thread_id = ready_rx
            .recv()
            .map_err(|_| PlatformError::Hotkey("ll hotkey hook exited before init".to_owned()))?
            .map_err(PlatformError::Hotkey)?;

        Ok(WinLlHookGuard {
            thread_id,
            join_handle: Some(handle),
        })
    }

    fn is_vk_down(vk: i32) -> bool {
        // SAFETY: Read-only Win32 key state query.
        (unsafe { GetAsyncKeyState(vk) } as u16 & 0x8000) != 0
    }

    fn schedule_win_menu_mask() {
        static MASK_TX: OnceLock<SyncSender<()>> = OnceLock::new();
        let tx = MASK_TX.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<()>(8);
            let _ = thread::Builder::new()
                .name("cbx-win-mask".to_owned())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        let input = INPUT {
                            r#type: INPUT_KEYBOARD,
                            Anonymous: INPUT_0 {
                                ki: KEYBDINPUT {
                                    wVk: VIRTUAL_KEY(VK_WIN_MASK),
                                    wScan: 0,
                                    dwFlags: KEYEVENTF_KEYUP,
                                    time: 0,
                                    dwExtraInfo: MASK_EXTRA_INFO,
                                },
                            },
                        };
                        // SAFETY: Single fully initialized `INPUT` struct injected off the hook thread.
                        unsafe {
                            let _ = SendInput(&[input], size_of::<INPUT>() as i32);
                        }
                    }
                });
            tx
        });
        let _ = tx.try_send(());
    }

    unsafe extern "system" fn runtime_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code == HC_ACTION as i32 && lparam.0 != 0 {
            let msg = wparam.0 as u32;
            let is_down = match msg {
                WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
                WM_KEYUP | WM_SYSKEYUP => Some(false),
                _ => None,
            };
            if let Some(is_key_down) = is_down {
                // SAFETY: Windows guarantees `lparam` points to `KBDLLHOOKSTRUCT` when `code == HC_ACTION`.
                let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                let input = RawKeyInput {
                    vk: kb.vkCode,
                    is_key_down,
                    is_injected_self: kb.dwExtraInfo == MASK_EXTRA_INFO,
                    physical_mods: HookModifiers {
                        ctrl: is_vk_down(i32::from(VK_CONTROL.0)),
                        alt: is_vk_down(i32::from(VK_MENU.0)),
                        shift: is_vk_down(i32::from(VK_SHIFT.0)),
                        meta: is_vk_down(i32::from(VK_LWIN.0)) || is_vk_down(i32::from(VK_RWIN.0)),
                    },
                };
                let decision = HOOK_STATE.with(|cell| {
                    let Ok(mut borrow) = cell.try_borrow_mut() else {
                        return super::HookDecision::PASS;
                    };
                    let Some(state) = borrow.as_mut() else {
                        return super::HookDecision::PASS;
                    };
                    let d = state.engine.process_at(input, Instant::now());
                    if let Some(ev) = d.emit {
                        (state.callback)(ev);
                    }
                    d
                });
                if decision.send_win_mask {
                    schedule_win_menu_mask();
                }
                if decision.suppress {
                    return LRESULT(1);
                }
            }
        }
        // SAFETY: Delegates non-suppressed keyboard events to the next hook in the chain.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    fn create_power_watcher_window() -> Option<HWND> {
        // SAFETY: Registers a hidden `WS_POPUP` class once and creates a 0x0 watcher window.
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

    unsafe extern "system" fn power_watcher_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if is_power_resume_event(msg, wparam.0) {
            HOOK_STATE.with(|cell| {
                let Ok(mut borrow) = cell.try_borrow_mut() else {
                    return;
                };
                let Some(state) = borrow.as_mut() else {
                    return;
                };
                state.engine.reset_latched_state();
                if let Some(old) = state.hhook.take() {
                    // SAFETY: Unhooks previous handle on owning thread.
                    unsafe {
                        let _ = UnhookWindowsHookEx(old);
                    }
                }
                // SAFETY: Reinstalls `WH_KEYBOARD_LL` after sleep/hibernate wake.
                if let Ok(new_hook) =
                    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(runtime_hook_proc), None, 0) }
                {
                    state.hhook = Some(new_hook);
                    tracing::debug!("reinstalled WH_KEYBOARD_LL after power resume");
                }
            });
        }
        // SAFETY: Delegates default window messages.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_engine_overrides_win_v_and_never_blocks_win_l() {
        let mut engine = HookDecisionEngine::new(vec![HookBinding {
            pressed_event: HotkeyEventKind::TogglePanelPressed,
            released_event: Some(HotkeyEventKind::TogglePanelReleased),
            modifiers: HookModifiers {
                ctrl: false,
                alt: false,
                shift: false,
                meta: true,
            },
            vk: 0x56,
        }]);
        let now = Instant::now();
        let meta = HookModifiers {
            ctrl: false,
            alt: false,
            shift: false,
            meta: true,
        };

        let down = engine.process_at(
            RawKeyInput {
                vk: 0x56,
                is_key_down: true,
                is_injected_self: false,
                physical_mods: meta,
            },
            now,
        );
        assert!(down.suppress);
        assert!(down.send_win_mask);
        assert_eq!(down.emit, Some(HotkeyEventKind::TogglePanelPressed));

        let up = engine.process_at(
            RawKeyInput {
                vk: 0x56,
                is_key_down: false,
                is_injected_self: false,
                physical_mods: meta,
            },
            now + Duration::from_millis(50),
        );
        assert!(up.suppress);
        assert_eq!(up.emit, Some(HotkeyEventKind::TogglePanelReleased));

        let lock = engine.process_at(
            RawKeyInput {
                vk: VK_L,
                is_key_down: true,
                is_injected_self: false,
                physical_mods: meta,
            },
            now + Duration::from_millis(80),
        );
        assert!(!lock.suppress);
        assert!(lock.emit.is_none());
    }
}
