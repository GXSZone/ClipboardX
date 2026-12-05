//! Thread-safe macOS CoreGraphics (`CGEvent`) key injection, physical keyboard/mouse queries,
//! `AXIsProcessTrusted` / `IsSecureEventInputEnabled` probes, and `global-hotkey` registration.

use std::ffi::c_void;
use std::ptr::null;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_input::{HotkeyCallback, HotkeyRegistrationGuard, PasteShortcut, parse_hotkey_spec};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

use crate::keymap::{
    MACOS_VK_ANSI_V, MACOS_VK_RETURN, MACOS_VK_TAB, map_key_to_code, map_key_to_macos_vk,
};
use crate::{
    K_CG_EVENT_FLAG_MASK_COMMAND, K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG,
    K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL, paste_command_event_flags,
    paste_local_events_filter_mask,
};

const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: i32 = 0;
const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;

#[cfg_attr(target_vendor = "apple", link(name = "Carbon", kind = "framework"))]
unsafe extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "ApplicationServices", kind = "framework")
)]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreFoundation", kind = "framework")
)]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

#[cfg_attr(
    target_vendor = "apple",
    link(name = "CoreGraphics", kind = "framework")
)]
unsafe extern "C" {
    fn CGEventSourceCreate(state_id: i32) -> *const c_void;
    fn CGEventSourceSetLocalEventsFilterDuringSuppressionState(
        source: *const c_void,
        filter: u32,
        state: u32,
    );
    fn CGEventSourceFlagsState(state_id: i32) -> u64;
    fn CGEventSourceKeyState(state_id: i32, key: u16) -> bool;
    fn CGEventSourceButtonState(state_id: i32, button: u32) -> bool;
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *mut c_void);
}

struct CfGuard(*const c_void);

impl CfGuard {
    unsafe fn from_owned(ptr: *const c_void) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    fn as_ptr(&self) -> *const c_void {
        self.0
    }
}

impl Drop for CfGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the uniquely owned CoreFoundation object.
            unsafe {
                CFRelease(self.0);
            }
            self.0 = null();
        }
    }
}

fn post_key_event(keycode: u16, flags: u64) -> Result<(), PlatformError> {
    // SAFETY: Creates thread-safe owned `CGEventSourceRef` and paired keyboard `CGEventRef`s
    // without touching HIToolbox main-queue APIs; all references are wrapped in `CfGuard`.
    unsafe {
        let source_raw = CGEventSourceCreate(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION);
        let source = CfGuard::from_owned(source_raw);
        let source_ptr = if let Some(ref src) = source {
            let filter = paste_local_events_filter_mask();
            CGEventSourceSetLocalEventsFilterDuringSuppressionState(
                src.as_ptr(),
                filter,
                K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL,
            );
            CGEventSourceSetLocalEventsFilterDuringSuppressionState(
                src.as_ptr(),
                filter,
                K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG,
            );
            src.as_ptr()
        } else {
            null()
        };

        let down_raw = CGEventCreateKeyboardEvent(source_ptr, keycode, true);
        let down = CfGuard::from_owned(down_raw.cast());
        let up_raw = CGEventCreateKeyboardEvent(source_ptr, keycode, false);
        let up = CfGuard::from_owned(up_raw.cast());

        let (Some(down), Some(up)) = (down, up) else {
            return Err(PlatformError::InputSimulation(
                "CGEventCreateKeyboardEvent returned null".to_owned(),
            ));
        };

        CGEventSetFlags(down.as_ptr().cast_mut(), flags);
        CGEventSetFlags(up.as_ptr().cast_mut(), flags);
        CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr().cast_mut());
        CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr().cast_mut());
    }
    Ok(())
}

pub(crate) fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool {
    let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
        return false;
    };
    if !(parsed.ctrl || parsed.alt || parsed.shift || parsed.meta) {
        return false;
    }
    // SAFETY: `CGEventSourceFlagsState` is a thread-safe read-only CoreGraphics query.
    let flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION) };
    (!parsed.ctrl || (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0)
        && (!parsed.alt || (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0)
        && (!parsed.shift || (flags & K_CG_EVENT_FLAG_MASK_SHIFT) != 0)
        && (!parsed.meta || (flags & K_CG_EVENT_FLAG_MASK_COMMAND) != 0)
}

pub(crate) fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool {
    let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
        return false;
    };
    let Some(keycode) = map_key_to_macos_vk(&parsed.main_key) else {
        return false;
    };
    // SAFETY: `CGEventSourceKeyState` is a thread-safe read-only CoreGraphics query.
    unsafe { CGEventSourceKeyState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, keycode) }
}

pub(crate) fn are_any_modifiers_held() -> bool {
    // SAFETY: `CGEventSourceFlagsState` is a thread-safe read-only CoreGraphics query.
    let flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION) };
    let mask = K_CG_EVENT_FLAG_MASK_SHIFT
        | K_CG_EVENT_FLAG_MASK_CONTROL
        | K_CG_EVENT_FLAG_MASK_ALTERNATE
        | K_CG_EVENT_FLAG_MASK_COMMAND;
    (flags & mask) != 0
}

pub(crate) fn is_left_mouse_button_down() -> bool {
    // SAFETY: Read-only CoreGraphics primary mouse button query (`0` = left button).
    unsafe { CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 0) }
}

pub(crate) fn is_any_mouse_button_down() -> bool {
    // SAFETY: Read-only CoreGraphics queries for left (`0`), right (`1`), and middle (`2`) buttons.
    unsafe {
        CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 0)
            || CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 1)
            || CGEventSourceButtonState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION, 2)
    }
}

pub(crate) fn is_accessibility_trusted() -> bool {
    // SAFETY: `AXIsProcessTrusted` takes no arguments and returns macOS Accessibility trust state.
    unsafe { AXIsProcessTrusted() }
}

pub(crate) fn is_secure_event_input_enabled() -> bool {
    // SAFETY: `IsSecureEventInputEnabled` is a thread-safe Carbon query (`0` = off, non-zero = on).
    unsafe { IsSecureEventInputEnabled() != 0 }
}

pub(crate) fn simulate_paste(_shortcut: PasteShortcut) -> Result<(), PlatformError> {
    if !is_accessibility_trusted() {
        return Err(PlatformError::AccessibilityPermissionDenied);
    }
    if is_secure_event_input_enabled() {
        return Err(PlatformError::SecureInputBlocked);
    }
    // macOS uses Cmd+V universally, including inside terminal emulators.
    post_key_event(MACOS_VK_ANSI_V, paste_command_event_flags())
}

pub(crate) fn simulate_key_tap(key: SimulatedKey) -> Result<(), PlatformError> {
    if !is_accessibility_trusted() {
        return Err(PlatformError::AccessibilityPermissionDenied);
    }
    if is_secure_event_input_enabled() {
        return Err(PlatformError::SecureInputBlocked);
    }
    let code = match key {
        SimulatedKey::Tab => MACOS_VK_TAB,
        SimulatedKey::Enter => MACOS_VK_RETURN,
    };
    post_key_event(code, 0)
}

fn to_hotkey(spec: &str) -> Option<HotKey> {
    let parsed = parse_hotkey_spec(spec)?;
    let code: Code = map_key_to_code(&parsed.main_key)?;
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

pub(crate) fn register_hotkeys(
    toggle_spec: &str,
    compact_spec: &str,
    pause_spec: &str,
    callback: HotkeyCallback,
) -> Result<HotkeyRegistrationGuard, PlatformError> {
    let manager = GlobalHotKeyManager::new()
        .map_err(|e| PlatformError::Hotkey(format!("init macOS hotkey manager failed: {e}")))?;
    let mut registered = Vec::new();
    let toggle_id = to_hotkey(toggle_spec).and_then(|hk| {
        manager.register(hk).ok().map(|()| {
            registered.push(hk);
            hk.id()
        })
    });
    let compact_id = to_hotkey(compact_spec).and_then(|hk| {
        manager.register(hk).ok().map(|()| {
            registered.push(hk);
            hk.id()
        })
    });
    let pause_id = to_hotkey(pause_spec).and_then(|hk| {
        manager.register(hk).ok().map(|()| {
            registered.push(hk);
            hk.id()
        })
    });

    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop_flag);
    let receiver = GlobalHotKeyEvent::receiver().clone();
    let _ = std::thread::Builder::new()
        .name("cbx-macos-hotkey".to_owned())
        .spawn(move || {
            while !stop_worker.load(Ordering::Relaxed) {
                let Ok(ev) = receiver.recv() else {
                    break;
                };
                if stop_worker.load(Ordering::Relaxed) {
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
        stop_flag.store(true, Ordering::Relaxed);
        for hk in registered {
            let _ = manager.unregister(hk);
        }
    }))
}
