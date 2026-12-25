//! On-demand hotkey key-up observer attached to the active Win32 `WH_KEYBOARD_LL` callback.
//!
//! Uses a lock-free `AtomicBool` fast path so normal keystrokes take zero locks when no hold
//! session or physical main-key hold is active.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use cbx_platform_shared::{HotkeyModifiers, HotkeyReleaseEvent, HotkeyReleaseSink};

use crate::ffi::win32_hwnd::is_vk_down;

struct HotkeyReleaseWatch {
    modifiers: HotkeyModifiers,
    vk: u32,
    sink: HotkeyReleaseSink,
}

static HOTKEY_RELEASE_ARMED: AtomicBool = AtomicBool::new(false);
static HOTKEY_RELEASE_WATCH: Mutex<Option<HotkeyReleaseWatch>> = Mutex::new(None);

/// Arms (`Some`) or disarms (`None`) on-demand key-up reporting from the active low-level hook.
pub(crate) fn watch_hotkey_release(
    watch: Option<(HotkeyModifiers, u32, HotkeyReleaseSink)>,
) -> bool {
    let enabled = watch.is_some();
    let Ok(mut slot) = HOTKEY_RELEASE_WATCH.lock() else {
        return false;
    };
    *slot = watch.map(|(modifiers, vk, sink)| HotkeyReleaseWatch {
        modifiers,
        vk,
        sink,
    });
    HOTKEY_RELEASE_ARMED.store(enabled, Ordering::Release);
    true
}

const fn is_modifier_vk(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0xA0..=0xA5 | 0x5B | 0x5C)
}

/// Evaluates whether a key-up event on `released_vk` affects the watched chord and notifies the
/// registered sink without blocking the hook when disarmed.
pub(crate) fn maybe_notify_hotkey_release(released_vk: u32, hw_mods: HotkeyModifiers) {
    if !HOTKEY_RELEASE_ARMED.load(Ordering::Acquire) {
        return;
    }
    let snapshot = HOTKEY_RELEASE_WATCH.try_lock().ok().and_then(|slot| {
        let watch = slot.as_ref()?;
        let relevant = released_vk == watch.vk || is_modifier_vk(released_vk);
        if !relevant {
            return None;
        }
        let main_key_held = if released_vk == watch.vk {
            false
        } else {
            is_vk_down(watch.vk as i32)
        };
        let mut mods = hw_mods;
        match released_vk {
            0x11 | 0xA2 | 0xA3 => mods.ctrl = false,
            0x12 | 0xA4 | 0xA5 => mods.alt = false,
            0x10 | 0xA0 | 0xA1 => mods.shift = false,
            0x5B | 0x5C => mods.meta = false,
            _ => {}
        }
        let modifier_held = !watch.modifiers.is_empty()
            && (!watch.modifiers.ctrl || mods.ctrl)
            && (!watch.modifiers.alt || mods.alt)
            && (!watch.modifiers.shift || mods.shift)
            && (!watch.modifiers.meta || mods.meta);
        Some((Arc::clone(&watch.sink), main_key_held, modifier_held))
    });
    if let Some((sink, main_key_held, modifier_held)) = snapshot {
        sink(HotkeyReleaseEvent {
            occurred_at: Instant::now(),
            main_key_held,
            modifier_held,
        });
    }
}
