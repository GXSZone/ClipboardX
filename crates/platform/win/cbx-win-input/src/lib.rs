#![allow(unsafe_code)]

//! Windows: zero-`enigo` `SendInput` atomic key injection,
//! physical key/mouse polling, and event-driven global hotkeys.

mod hook_ll;
mod vk_map;

pub use hook_ll::{
    HookBinding, HookDecision, HookDecisionEngine, HookModifiers, RawKeyInput,
    is_power_resume_event, is_reserved_system_key,
};
pub use vk_map::map_key_to_vk;

use cbx_model::{PlatformError, SimulatedKey};
use cbx_plat_input::{
    HotkeyCallback, HotkeyRegistrationGuard, InputAndHotkeyBackend, PasteShortcut,
};

/// Windows input simulation and global hotkey backend.
#[derive(Debug, Default)]
pub struct WinInputBackend;

impl WinInputBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(windows)]
mod imp {
    use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
    use cbx_plat_input::{
        HotkeyCallback, HotkeyRegistrationGuard, PasteShortcut, parse_hotkey_spec,
    };
    use global_hotkey::hotkey::{Code, HotKey, Modifiers};
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT,
        KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON,
        VK_MENU, VK_RBUTTON, VK_RETURN, VK_RWIN, VK_SHIFT, VK_TAB, VK_V,
    };

    use crate::vk_map::{map_key_to_code, map_key_to_vk};

    pub fn is_vk_down(vk: i32) -> bool {
        // SAFETY: `GetAsyncKeyState` is a lock-free read-only Win32 key state query.
        let state = unsafe { GetAsyncKeyState(vk) };
        (state as u16 & 0x8000) != 0
    }

    pub fn is_modifier_held(hotkey_spec: &str) -> bool {
        let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
            return false;
        };
        if !(parsed.ctrl || parsed.alt || parsed.shift || parsed.meta) {
            return false;
        }
        if parsed.alt && !is_vk_down(i32::from(VK_MENU.0)) {
            return false;
        }
        if parsed.ctrl && !is_vk_down(i32::from(VK_CONTROL.0)) {
            return false;
        }
        if parsed.shift && !is_vk_down(i32::from(VK_SHIFT.0)) {
            return false;
        }
        if parsed.meta && !(is_vk_down(i32::from(VK_LWIN.0)) || is_vk_down(i32::from(VK_RWIN.0))) {
            return false;
        }
        true
    }

    pub fn is_main_key_held(hotkey_spec: &str) -> bool {
        let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
            return false;
        };
        map_key_to_vk(&parsed.main_key).is_some_and(|vk| is_vk_down(i32::from(vk)))
    }

    pub fn are_any_modifiers_held() -> bool {
        [
            i32::from(VK_MENU.0),
            i32::from(VK_SHIFT.0),
            i32::from(VK_CONTROL.0),
            i32::from(VK_LWIN.0),
            i32::from(VK_RWIN.0),
        ]
        .into_iter()
        .any(is_vk_down)
    }

    pub fn is_left_mouse_down() -> bool {
        is_vk_down(i32::from(VK_LBUTTON.0))
    }

    pub fn is_any_mouse_down() -> bool {
        is_vk_down(i32::from(VK_LBUTTON.0))
            || is_vk_down(i32::from(VK_RBUTTON.0))
            || is_vk_down(i32::from(VK_MBUTTON.0))
    }

    fn key_input(vk: VIRTUAL_KEY, key_up: bool) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: if key_up {
                        KEYEVENTF_KEYUP
                    } else {
                        KEYBD_EVENT_FLAGS(0)
                    },
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    pub fn simulate_paste(shortcut: PasteShortcut) -> Result<(), PlatformError> {
        let sent = match shortcut {
            PasteShortcut::Standard => {
                let batch = [
                    key_input(VK_CONTROL, false),
                    key_input(VK_V, false),
                    key_input(VK_V, true),
                    key_input(VK_CONTROL, true),
                ];
                // SAFETY: Fully initialized 4-element `INPUT_KEYBOARD` stack array.
                let n = unsafe { SendInput(&batch, std::mem::size_of::<INPUT>() as i32) };
                (n, batch.len() as u32)
            }
            PasteShortcut::CtrlShiftV => {
                let batch = [
                    key_input(VK_CONTROL, false),
                    key_input(VK_SHIFT, false),
                    key_input(VK_V, false),
                    key_input(VK_V, true),
                    key_input(VK_SHIFT, true),
                    key_input(VK_CONTROL, true),
                ];
                // SAFETY: Fully initialized 6-element `INPUT_KEYBOARD` stack array.
                let n = unsafe { SendInput(&batch, std::mem::size_of::<INPUT>() as i32) };
                (n, batch.len() as u32)
            }
        };
        if sent.0 != sent.1 {
            return Err(PlatformError::InputSimulation(format!(
                "SendInput injected {}/{} events",
                sent.0, sent.1
            )));
        }
        Ok(())
    }

    pub fn simulate_key_tap(key: SimulatedKey) -> Result<(), PlatformError> {
        let vk = match key {
            SimulatedKey::Tab => VK_TAB,
            SimulatedKey::Enter => VK_RETURN,
        };
        let batch = [key_input(vk, false), key_input(vk, true)];
        // SAFETY: Fully initialized 2-element `INPUT_KEYBOARD` stack array.
        let sent = unsafe { SendInput(&batch, std::mem::size_of::<INPUT>() as i32) };
        if sent != batch.len() as u32 {
            return Err(PlatformError::InputSimulation(format!(
                "SendInput({key:?}) injected {sent}/2 events"
            )));
        }
        Ok(())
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

    fn to_ll_binding(
        spec: &str,
        pressed_event: HotkeyEventKind,
        released_event: Option<HotkeyEventKind>,
    ) -> Option<crate::hook_ll::HookBinding> {
        let parsed = parse_hotkey_spec(spec)?;
        let vk = u32::from(map_key_to_vk(&parsed.main_key)?);
        let mods = crate::hook_ll::HookModifiers {
            ctrl: parsed.ctrl,
            alt: parsed.alt,
            shift: parsed.shift,
            meta: parsed.meta,
        };
        if crate::hook_ll::is_reserved_system_key(mods, vk) {
            return None;
        }
        Some(crate::hook_ll::HookBinding {
            pressed_event,
            released_event,
            modifiers: mods,
            vk,
        })
    }

    pub fn register_hotkeys(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        let shared_cb = std::sync::Arc::new(callback);
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| PlatformError::Hotkey(format!("init hotkey manager failed: {e}")))?;
        let mut registered = Vec::new();
        let mut ll_bindings = Vec::new();

        let mut register_one = |spec: &str,
                                pressed: HotkeyEventKind,
                                released: Option<HotkeyEventKind>|
         -> Option<u32> {
            let parsed = parse_hotkey_spec(spec)?;
            if parsed.meta {
                if let Some(binding) = to_ll_binding(spec, pressed, released) {
                    ll_bindings.push(binding);
                }
                return None;
            }
            if let Some(hk) = to_hotkey(spec)
                && manager.register(hk).is_ok()
            {
                registered.push(hk);
                return Some(hk.id());
            }
            if let Some(binding) = to_ll_binding(spec, pressed, released) {
                ll_bindings.push(binding);
            }
            None
        };

        let toggle_id = register_one(
            toggle_spec,
            HotkeyEventKind::TogglePanelPressed,
            Some(HotkeyEventKind::TogglePanelReleased),
        );
        let compact_id = register_one(compact_spec, HotkeyEventKind::ToggleCompactPressed, None);
        let pause_id = register_one(pause_spec, HotkeyEventKind::TogglePausePressed, None);

        let ll_guard = if ll_bindings.is_empty() {
            None
        } else {
            let cb_ll = std::sync::Arc::clone(&shared_cb);
            crate::hook_ll::runtime::start_ll_hook(
                ll_bindings,
                Box::new(move |ev| {
                    cb_ll(ev);
                }),
            )
            .ok()
        };

        let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_worker = std::sync::Arc::clone(&stop_flag);
        let receiver = GlobalHotKeyEvent::receiver().clone();
        let cb_ghk = std::sync::Arc::clone(&shared_cb);
        let _ = std::thread::Builder::new()
            .name("cbx-win-hotkey".to_owned())
            .spawn(move || {
                while !stop_worker.load(std::sync::atomic::Ordering::Relaxed) {
                    let Ok(ev) = receiver.recv() else {
                        break;
                    };
                    if stop_worker.load(std::sync::atomic::Ordering::Relaxed) {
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
                        cb_ghk(k);
                    }
                }
            });

        Ok(HotkeyRegistrationGuard::new(move || {
            stop_flag.store(true, std::sync::atomic::Ordering::Relaxed);
            drop(ll_guard);
            for hk in registered {
                let _ = manager.unregister(hk);
            }
        }))
    }
}

#[cfg(not(windows))]
mod imp {
    use cbx_model::{PlatformError, SimulatedKey};
    use cbx_plat_input::{HotkeyCallback, HotkeyRegistrationGuard, PasteShortcut};

    pub fn is_modifier_held(_: &str) -> bool {
        false
    }
    pub fn is_main_key_held(_: &str) -> bool {
        false
    }
    pub fn are_any_modifiers_held() -> bool {
        false
    }
    pub fn is_left_mouse_down() -> bool {
        false
    }
    pub fn is_any_mouse_down() -> bool {
        false
    }
    pub fn simulate_paste(_: PasteShortcut) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn simulate_key_tap(_: SimulatedKey) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn register_hotkeys(
        _: &str,
        _: &str,
        _: &str,
        _: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        Ok(HotkeyRegistrationGuard::noop())
    }
}

impl InputAndHotkeyBackend for WinInputBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        imp::is_modifier_held(hotkey_spec)
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        imp::is_main_key_held(hotkey_spec)
    }

    fn are_any_modifiers_held(&self) -> bool {
        imp::are_any_modifiers_held()
    }

    fn is_left_mouse_button_down(&self) -> bool {
        imp::is_left_mouse_down()
    }

    fn is_any_mouse_button_down(&self) -> bool {
        imp::is_any_mouse_down()
    }

    fn is_accessibility_trusted(&self) -> bool {
        true
    }

    fn simulate_paste(&self, shortcut: PasteShortcut) -> Result<(), PlatformError> {
        imp::simulate_paste(shortcut)
    }

    fn simulate_key_tap(&self, key: SimulatedKey) -> Result<(), PlatformError> {
        imp::simulate_key_tap(key)
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        callback: HotkeyCallback,
    ) -> Result<HotkeyRegistrationGuard, PlatformError> {
        imp::register_hotkeys(toggle_spec, compact_spec, pause_spec, callback)
    }
}

#[cfg(test)]
mod tests {
    use cbx_plat_input::parse_hotkey_spec;

    use super::*;

    #[test]
    fn hotkey_spec_lookup_maps_common_windows_keys() {
        assert_eq!(vk_map::map_key_to_vk("v"), Some(0x56));
        assert_eq!(vk_map::map_key_to_vk("\\"), Some(0xDC));
        assert_eq!(vk_map::map_key_to_vk("f8"), Some(0x77));
        assert!(parse_hotkey_spec("Alt+V").is_some());
    }
}
