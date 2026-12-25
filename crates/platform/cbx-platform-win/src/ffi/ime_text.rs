//! Keyboard-layout text translation and IMM input-method state for the passive text hand-off:
//! which characters a key produces in the external app's layout, whether that app's input
//! method composes letters right now, and whether the panel's own context is ready to.

use cbx_platform_shared::{HotkeyModifiers, ImeTextState};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::Ime::{
    IME_CMODE_NATIVE, IME_CONVERSION_MODE, ImmGetContext, ImmGetConversionStatus,
    ImmGetDefaultIMEWnd, ImmGetOpenStatus, ImmReleaseContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, HKL, ToUnicodeEx, VK_CAPITAL, VK_CONTROL, VK_LCONTROL,
    VK_LMENU, VK_LSHIFT, VK_MENU, VK_RMENU, VK_SHIFT, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SendMessageTimeoutW,
    WM_IME_CONTROL,
};

const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_GETOPENSTATUS: usize = 0x0005;
/// Bound for the cross-process input-method query issued from the hook thread.
const IME_QUERY_TIMEOUT_MS: u32 = 20;
/// `ToUnicodeEx` flag: translate without touching the system dead-key state (Windows 10 1607+).
const TOUNICODE_KEEP_KEYBOARD_STATE: u32 = 0x4;
const LANG_CHINESE: u16 = 0x04;
const LANG_JAPANESE: u16 = 0x11;
const LANG_KOREAN: u16 = 0x12;

/// Text-input facts about the window that currently has the foreground.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ForegroundTextContext {
    pub(crate) layout: HKL,
    pub(crate) cjk: bool,
    pub(crate) ime: Option<ImeTextState>,
}

/// What a key produces in a keyboard layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum KeyText {
    Text(String),
    /// The key starts a dead-key sequence that the system must compose.
    DeadKey,
    /// The key produces no character.
    Nothing,
}

fn is_cjk_layout(layout: HKL) -> bool {
    let primary = (layout.0 as usize as u16) & 0x3FF;
    matches!(primary, LANG_CHINESE | LANG_JAPANESE | LANG_KOREAN)
}

fn query_ime_window(ime_wnd: HWND, command: usize) -> Option<usize> {
    let mut result = 0usize;
    // SAFETY: `ime_wnd` is a default IME window; `WM_IME_CONTROL` queries are read-only and the
    // abort-if-hung timeout keeps the hook thread from waiting on an unresponsive process.
    let sent = unsafe {
        SendMessageTimeoutW(
            ime_wnd,
            WM_IME_CONTROL,
            WPARAM(command),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            IME_QUERY_TIMEOUT_MS,
            Some(&mut result),
        )
    };
    (sent.0 != 0).then_some(result)
}

/// Layout and input-method state of the foreground window's thread.
pub(crate) fn foreground_text_context() -> ForegroundTextContext {
    // SAFETY: Read-only window, thread and layout queries.
    let (fg, layout) = unsafe {
        let fg = GetForegroundWindow();
        let thread = GetWindowThreadProcessId(fg, None);
        (fg, GetKeyboardLayout(thread))
    };
    let cjk = is_cjk_layout(layout);
    // Non-CJK layouts never trigger native IME hand-off; skip cross-process IME queries to keep
    // `WH_KEYBOARD_LL` latency well below `LowLevelHooksTimeout`.
    if !cjk || fg.0.is_null() {
        return ForegroundTextContext {
            layout,
            cjk,
            ime: None,
        };
    }
    // SAFETY: Read-only default IME window lookup for a non-null foreground window.
    let ime_wnd = unsafe { ImmGetDefaultIMEWnd(fg) };
    let ime = if ime_wnd.0.is_null() {
        None
    } else {
        match query_ime_window(ime_wnd, IMC_GETOPENSTATUS) {
            Some(0) => Some(ImeTextState {
                open: false,
                native: false,
            }),
            Some(_) => {
                query_ime_window(ime_wnd, IMC_GETCONVERSIONMODE).map(|conversion| ImeTextState {
                    open: true,
                    native: (conversion as u32 & IME_CMODE_NATIVE.0) != 0,
                })
            }
            None => None,
        }
    };
    ForegroundTextContext { layout, cjk, ime }
}

/// Input-method state attached to `hwnd`, a window of the calling thread; `None` while no input
/// context is associated (the focused element does not take text).
pub(crate) fn own_window_ime_state(hwnd: HWND) -> Option<ImeTextState> {
    // SAFETY: `hwnd` belongs to the calling thread; the context is released before returning.
    unsafe {
        let himc = ImmGetContext(hwnd);
        if himc.0.is_null() {
            return None;
        }
        let open = ImmGetOpenStatus(himc).as_bool();
        let mut conversion = IME_CONVERSION_MODE(0);
        let read = ImmGetConversionStatus(himc, Some(&mut conversion), None).as_bool();
        let _ = ImmReleaseContext(hwnd, himc);
        Some(ImeTextState {
            open,
            native: read && (conversion.0 & IME_CMODE_NATIVE.0) != 0,
        })
    }
}

/// Keyboard layout of the calling thread.
pub(crate) fn current_thread_layout() -> HKL {
    // SAFETY: `0` selects the calling thread.
    unsafe { GetKeyboardLayout(0) }
}

/// Whether the calling thread's layout carries an input method.
pub(crate) fn current_layout_is_cjk() -> bool {
    is_cjk_layout(current_thread_layout())
}

/// Characters `vk` produces in `layout` with the given modifiers, without disturbing the
/// system's dead-key state. `alt_gr` marks Ctrl+Alt produced by the AltGr key.
pub(crate) fn translate_key(
    vk: u32,
    scan: u32,
    mods: HotkeyModifiers,
    alt_gr: bool,
    layout: HKL,
) -> KeyText {
    let mut state = [0u8; 256];
    if mods.shift {
        state[usize::from(VK_SHIFT.0)] = 0x80;
        state[usize::from(VK_LSHIFT.0)] = 0x80;
    }
    if alt_gr {
        state[usize::from(VK_CONTROL.0)] = 0x80;
        state[usize::from(VK_LCONTROL.0)] = 0x80;
        state[usize::from(VK_MENU.0)] = 0x80;
        state[usize::from(VK_RMENU.0)] = 0x80;
    } else if mods.alt {
        state[usize::from(VK_MENU.0)] = 0x80;
        state[usize::from(VK_LMENU.0)] = 0x80;
    }
    // SAFETY: Reads the toggle bit of Caps Lock for the calling thread.
    if unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1 != 0 {
        state[usize::from(VK_CAPITAL.0)] = 0x01;
    }
    let mut buf = [0u16; 8];
    // SAFETY: `state` and `buf` are valid for the call; the flag leaves the kernel keyboard
    // state, including any pending dead key, untouched.
    let written = unsafe {
        ToUnicodeEx(
            vk,
            scan,
            &state,
            &mut buf,
            TOUNICODE_KEEP_KEYBOARD_STATE,
            Some(layout),
        )
    };
    match written {
        n if n < 0 => KeyText::DeadKey,
        0 => KeyText::Nothing,
        n => {
            let len = usize::try_from(n).unwrap_or(0).min(buf.len());
            let text: String = char::decode_utf16(buf[..len].iter().copied())
                .filter_map(Result::ok)
                .filter(|ch| !ch.is_control())
                .collect();
            if text.is_empty() {
                KeyText::Nothing
            } else {
                KeyText::Text(text)
            }
        }
    }
}

/// Virtual key and Shift state that type `ch` in `layout`, when a single unmodified or shifted
/// key produces it.
pub(crate) fn key_for_char(ch: char, layout: HKL) -> Option<(u32, bool)> {
    let mut units = [0u16; 2];
    let encoded = ch.encode_utf16(&mut units);
    if encoded.len() != 1 {
        return None;
    }
    // SAFETY: Pure layout lookup.
    let scanned = unsafe { VkKeyScanExW(units[0], layout) };
    if scanned == -1 {
        return None;
    }
    let vk = u32::from(scanned as u16 & 0xFF);
    let shift_state = (scanned as u16 >> 8) & 0xFF;
    // Only plain or shifted keys are replayable; Ctrl/Alt combinations would trigger shortcuts.
    if shift_state & !1 != 0 {
        return None;
    }
    Some((vk, shift_state & 1 != 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_language_detection_covers_cjk_only() {
        let zh = HKL(0x0804_0804usize as *mut core::ffi::c_void);
        let ja = HKL(0x0411_0411usize as *mut core::ffi::c_void);
        let ko = HKL(0x0412_0412usize as *mut core::ffi::c_void);
        let en = HKL(0x0409_0409usize as *mut core::ffi::c_void);
        assert!(is_cjk_layout(zh));
        assert!(is_cjk_layout(ja));
        assert!(is_cjk_layout(ko));
        assert!(!is_cjk_layout(en));
    }

    #[test]
    fn current_layout_translates_letters_and_maps_them_back() {
        // Every layout the test machines use keeps `VK_A` on a letter key.
        let layout = current_thread_layout();
        let none = HotkeyModifiers::NONE;
        let shift = HotkeyModifiers {
            shift: true,
            ..HotkeyModifiers::NONE
        };
        let lower = translate_key(0x41, 0x1E, none, false, layout);
        let upper = translate_key(0x41, 0x1E, shift, false, layout);
        // SAFETY: Reads the Caps Lock toggle bit of the test thread.
        let caps = unsafe { GetKeyState(i32::from(VK_CAPITAL.0)) } & 1 != 0;
        if !caps {
            assert_eq!(lower, KeyText::Text("a".to_owned()));
            assert_eq!(upper, KeyText::Text("A".to_owned()));
        }
        assert_eq!(
            translate_key(0x70, 0x3B, none, false, layout),
            KeyText::Nothing
        );
        assert_eq!(key_for_char('a', layout), Some((0x41, false)));
        assert_eq!(key_for_char('A', layout), Some((0x41, true)));
        assert_eq!(key_for_char('中', layout), None);
    }
}
