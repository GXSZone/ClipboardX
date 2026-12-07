#![allow(unsafe_code)]

//! Windows physical key/mouse polling, atomic `SendInput` paste/key synthesis, three-slot
//! `global-hotkey` registration, and `WH_KEYBOARD_LL` low-level hook fallback for `Win+*` shortcuts.

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_input::{
    HotkeyCaptureSubscription, HotkeyRegistrationIssueCallback, HotkeySubscription, InputBackend,
    PasteShortcut,
};

#[cfg(target_os = "windows")]
mod hook_engine;
#[cfg(target_os = "windows")]
mod hook_ll;
#[cfg(target_os = "windows")]
mod sim;

/// Windows native implementation of [`InputBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinInputBackend;

impl WinInputBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod win_hotkey {
    use std::sync::atomic::{AtomicBool, Ordering};

    use cbx_model::{HotkeyEventKind, PlatformError};
    use cbx_plat_input::{
        CapturedHotkeyEvent, GlobalHotkeyDispatchSlot, HotkeyCaptureSubscription,
        HotkeyRegistrationIssueCallback, HotkeySlotSpecs, HotkeySubscription,
        plan_and_register_hotkey_slots,
    };
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

    use crate::hook_ll::{WinHotkeyCaptureGuard, WinHotkeyHook};

    static DISPATCH_SLOT: GlobalHotkeyDispatchSlot = GlobalHotkeyDispatchSlot::new();

    pub(super) struct WinHotkeySubscription {
        manager: GlobalHotKeyManager,
        toggle_id: u32,
        compact_id: u32,
        pause_id: u32,
        registered: Vec<HotKey>,
        hook: Option<WinHotkeyHook>,
        owns_dispatch: AtomicBool,
    }

    impl WinHotkeySubscription {
        fn try_claim_dispatch(&self) -> bool {
            if self.owns_dispatch.load(Ordering::Acquire) {
                return true;
            }
            if DISPATCH_SLOT.ensure_single_dispatcher() {
                self.owns_dispatch.store(true, Ordering::Release);
                true
            } else {
                false
            }
        }
    }

    impl HotkeySubscription for WinHotkeySubscription {
        fn poll_event(&self) -> Option<HotkeyEventKind> {
            if self.try_claim_dispatch() {
                while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
                    if ev.state != HotKeyState::Pressed {
                        continue;
                    }
                    if ev.id == self.toggle_id {
                        return Some(HotkeyEventKind::TogglePanelPressed);
                    }
                    if ev.id == self.compact_id {
                        return Some(HotkeyEventKind::ToggleCompactPressed);
                    }
                    if ev.id == self.pause_id {
                        return Some(HotkeyEventKind::TogglePausePressed);
                    }
                }
            }
            self.hook.as_ref().and_then(WinHotkeyHook::try_recv)
        }

        fn is_system_hook_active(&self) -> bool {
            self.hook.is_some()
        }
    }

    impl Drop for WinHotkeySubscription {
        fn drop(&mut self) {
            self.hook = None;
            let _ = self.manager.unregister_all(&self.registered);
            if self.owns_dispatch.swap(false, Ordering::AcqRel) {
                DISPATCH_SLOT.release_dispatcher();
            }
        }
    }

    pub(super) struct WinHotkeyCapture {
        guard: WinHotkeyCaptureGuard,
    }

    impl HotkeyCaptureSubscription for WinHotkeyCapture {
        fn try_recv(&self) -> Option<CapturedHotkeyEvent> {
            self.guard.try_recv()
        }
    }

    pub(super) fn register_hotkeys(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        let manager = GlobalHotKeyManager::new()
            .map_err(|err| PlatformError::Hotkey(format!("init hotkey manager failed: {err}")))?;

        let plan = plan_and_register_hotkey_slots(
            HotkeySlotSpecs {
                toggle: toggle_spec,
                compact: compact_spec,
                pause: pause_spec,
            },
            required_slot,
            true,
            &on_issue,
            |hk| manager.register(hk).map_err(|err| err.to_string()),
            |regs| {
                let _ = manager.unregister_all(regs);
            },
        )?;

        let hook = if plan.hook_bindings.is_empty() {
            None
        } else {
            match WinHotkeyHook::start(plan.hook_bindings) {
                Ok(active_hook) => Some(active_hook),
                Err(err) => {
                    let _ = manager.unregister_all(&plan.registered);
                    return Err(err);
                }
            }
        };

        let owns_dispatch = AtomicBool::new(DISPATCH_SLOT.ensure_single_dispatcher());
        Ok(Box::new(WinHotkeySubscription {
            manager,
            toggle_id: plan.toggle_id,
            compact_id: plan.compact_id,
            pause_id: plan.pause_id,
            registered: plan.registered,
            hook,
            owns_dispatch,
        }))
    }

    pub(super) fn start_hotkey_capture()
    -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        let maybe_guard = WinHotkeyCaptureGuard::start()?;
        Ok(maybe_guard.map(|guard| {
            Box::new(WinHotkeyCapture { guard }) as Box<dyn HotkeyCaptureSubscription>
        }))
    }
}

#[cfg(target_os = "windows")]
impl InputBackend for WinInputBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        sim::is_hotkey_modifier_held(hotkey_spec)
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        sim::is_hotkey_main_key_held(hotkey_spec)
    }

    fn are_any_modifiers_held(&self) -> bool {
        sim::are_any_modifiers_held()
    }

    fn is_left_mouse_button_down(&self) -> bool {
        sim::is_left_mouse_button_down()
    }

    fn is_any_mouse_button_down(&self) -> bool {
        sim::is_any_mouse_button_down()
    }

    fn is_accessibility_trusted(&self) -> bool {
        true
    }

    fn send_native_paste_with_shortcut(
        &self,
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        Some(sim::send_native_paste_chord(shortcut))
    }

    fn send_native_key_tap(&self, key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        Some(sim::send_native_key_tap(key))
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        win_hotkey::register_hotkeys(
            toggle_spec,
            compact_spec,
            pause_spec,
            required_slot,
            on_issue,
        )
    }

    fn start_hotkey_capture(
        &self,
    ) -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        win_hotkey::start_hotkey_capture()
    }
}

#[cfg(not(target_os = "windows"))]
impl InputBackend for WinInputBackend {
    fn is_hotkey_modifier_held(&self, _hotkey_spec: &str) -> bool {
        false
    }

    fn is_hotkey_main_key_held(&self, _hotkey_spec: &str) -> bool {
        false
    }

    fn are_any_modifiers_held(&self) -> bool {
        false
    }

    fn is_left_mouse_button_down(&self) -> bool {
        false
    }

    fn is_any_mouse_button_down(&self) -> bool {
        false
    }

    fn is_accessibility_trusted(&self) -> bool {
        false
    }

    fn send_native_paste_with_shortcut(
        &self,
        _shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        None
    }

    fn send_native_key_tap(&self, _key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        None
    }

    fn register_hotkeys(
        &self,
        _toggle_spec: &str,
        _compact_spec: &str,
        _pause_spec: &str,
        _required_slot: Option<HotkeyEventKind>,
        _on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows input backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn start_hotkey_capture(
        &self,
    ) -> Result<Option<Box<dyn HotkeyCaptureSubscription>>, PlatformError> {
        Ok(None)
    }
}
