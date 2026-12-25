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
///
/// Returns `false` when arming is requested while no `WH_KEYBOARD_LL` hook is installed so the
/// shell immediately degrades to safe toggle/focus-release handling instead of waiting indefinitely.
pub(crate) fn watch_hotkey_release(
    watch: Option<(HotkeyModifiers, u32, HotkeyReleaseSink)>,
) -> bool {
    let Ok(mut slot) = HOTKEY_RELEASE_WATCH.lock() else {
        return false;
    };
    match watch {
        None => {
            HOTKEY_RELEASE_ARMED.store(false, Ordering::Release);
            *slot = None;
            true
        }
        Some((modifiers, vk, sink)) => {
            if !super::kbd_hook::has_active_keyboard_hook() {
                HOTKEY_RELEASE_ARMED.store(false, Ordering::Release);
                *slot = None;
                return false;
            }
            *slot = Some(HotkeyReleaseWatch {
                modifiers,
                vk,
                sink,
            });
            HOTKEY_RELEASE_ARMED.store(true, Ordering::Release);
            true
        }
    }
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    const VK_V: u32 = 0x56;
    const VK_MENU: u32 = 0x12;
    const VK_A: u32 = 0x41;

    static TEST_SERIAL_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn watch_hotkey_release_refuses_arming_without_active_hook() {
        let _guard = TEST_SERIAL_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _ = watch_hotkey_release(None);
        if super::super::kbd_hook::has_active_keyboard_hook() {
            return;
        }
        let sink: HotkeyReleaseSink = Arc::new(|_| {});
        let mods = HotkeyModifiers {
            alt: true,
            ..Default::default()
        };
        assert!(!watch_hotkey_release(Some((mods, VK_V, sink))));
        assert!(!HOTKEY_RELEASE_ARMED.load(Ordering::Acquire));
    }

    #[test]
    fn maybe_notify_hotkey_release_filters_unrelated_keys_and_tracks_release_order() {
        let _guard = TEST_SERIAL_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let received: Arc<Mutex<Vec<(bool, bool)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_buf = Arc::clone(&received);
        let sink: HotkeyReleaseSink = Arc::new(move |ev| {
            if let Ok(mut buf) = sink_buf.lock() {
                buf.push((ev.main_key_held, ev.modifier_held));
            }
        });
        let mods = HotkeyModifiers {
            alt: true,
            ..Default::default()
        };
        {
            let Ok(mut slot) = HOTKEY_RELEASE_WATCH.lock() else {
                panic!("watch slot lock poisoned");
            };
            *slot = Some(HotkeyReleaseWatch {
                modifiers: mods,
                vk: VK_V,
                sink,
            });
            HOTKEY_RELEASE_ARMED.store(true, Ordering::Release);
        }

        // Unrelated key release must emit nothing.
        maybe_notify_hotkey_release(VK_A, mods);
        assert!(received.lock().map(|b| b.is_empty()).unwrap_or(false));

        // Main key release while Alt is still down reports main=false, modifier=true.
        maybe_notify_hotkey_release(VK_V, mods);
        // Modifier release clears modifier_held to false.
        maybe_notify_hotkey_release(VK_MENU, mods);

        let _ = watch_hotkey_release(None);
        // After disarming, subsequent key-ups must emit nothing.
        maybe_notify_hotkey_release(VK_V, mods);

        let events = received.lock().map(|b| b.clone()).unwrap_or_default();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0], (false, true));
        assert!(!events[1].1);
    }
}
