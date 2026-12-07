#![allow(unsafe_code)]

//! macOS CoreGraphics physical keyboard/mouse polling, Accessibility trust checks, thread-safe
//! synthetic paste/key-tap injection (`Cmd+V` / `Ctrl+Shift+V` / `Tab` / `Enter` via `CGEventPost`),
//! and three-slot `global-hotkey` registration (`InputBackend`).

#[cfg(target_os = "macos")]
mod objc_ffi;

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_input::{
    GlobalHotkeyDispatchSlot, HotkeyModifiers, HotkeyRegistrationIssueCallback, HotkeySlotSpecs,
    HotkeySubscription, InputBackend, MACOS_VK_RETURN, MACOS_VK_TAB, PasteShortcut,
    plan_and_register_hotkey_slots,
};
use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// CoreGraphics Shift modifier mask (`kCGEventFlagMaskShift`).
pub const K_CG_EVENT_FLAG_MASK_SHIFT: u64 = 0x0002_0000;
/// CoreGraphics Control modifier mask (`kCGEventFlagMaskControl`).
pub const K_CG_EVENT_FLAG_MASK_CONTROL: u64 = 0x0004_0000;
/// CoreGraphics Option/Alt modifier mask (`kCGEventFlagMaskAlternate`).
pub const K_CG_EVENT_FLAG_MASK_ALTERNATE: u64 = 0x0008_0000;
/// CoreGraphics Command modifier mask (`kCGEventFlagMaskCommand` / `NX_COMMANDMASK`).
pub const K_CG_EVENT_FLAG_MASK_COMMAND: u64 = 0x0010_0000;

/// Device-dependent Left Command modifier bit (`NX_DEVICELCMDKEYMASK`).
///
/// Remote Desktop and VM clients inspect device-level modifier bits alongside
/// `kCGEventFlagMaskCommand`; including this bit ensures synthetic `Cmd+V` never degrades into `'v'`.
pub const K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND: u64 = 0x0000_0008;

/// CoreGraphics local-event filter bit permitting local mouse events during suppression.
pub const K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS: u32 = 0x0000_0001;
/// CoreGraphics local-event filter bit permitting local keyboard events during suppression.
pub const K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_KEYBOARD_EVENTS: u32 = 0x0000_0002;
/// CoreGraphics local-event filter bit permitting system-defined events during suppression.
pub const K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS: u32 = 0x0000_0004;

/// CoreGraphics suppression state covering the post-event suppression interval (`0`).
pub const K_CG_EVENT_SUPPRESSION_STATE_SUPPRESSION_INTERVAL: u32 = 0;
/// CoreGraphics suppression state active during remote mouse drag (`1`).
pub const K_CG_EVENT_SUPPRESSION_STATE_REMOTE_MOUSE_DRAG: u32 = 1;

static HOTKEY_DISPATCH_SLOT: GlobalHotkeyDispatchSlot = GlobalHotkeyDispatchSlot::new();

/// Returns the CoreGraphics modifier flags for standard macOS `Cmd+V` pasting.
pub const fn paste_command_event_flags() -> u64 {
    K_CG_EVENT_FLAG_MASK_COMMAND | K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND
}

/// Maps a [`PasteShortcut`] into the corresponding CoreGraphics modifier flag bitmask.
pub const fn paste_event_flags_for_shortcut(shortcut: PasteShortcut) -> u64 {
    match shortcut {
        PasteShortcut::PrimaryV => paste_command_event_flags(),
        PasteShortcut::CtrlShiftV => K_CG_EVENT_FLAG_MASK_CONTROL | K_CG_EVENT_FLAG_MASK_SHIFT,
    }
}

/// Returns the CoreGraphics local-event filter mask applied while posting synthetic paste events.
pub const fn paste_local_events_filter_mask() -> u32 {
    K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS
        | K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS
}

/// Maps a [`SimulatedKey`] into its macOS Carbon virtual keycode (`kVK_*`).
pub const fn simulated_key_to_macos_keycode(key: SimulatedKey) -> u16 {
    match key {
        SimulatedKey::Tab => MACOS_VK_TAB,
        SimulatedKey::Enter => MACOS_VK_RETURN,
    }
}

/// Evaluates whether all required modifiers in `mods` are present in CoreGraphics `flags`.
pub const fn modifiers_match_cg_flags(mods: HotkeyModifiers, flags: u64) -> bool {
    if mods.is_empty() {
        return false;
    }
    (!mods.ctrl || (flags & K_CG_EVENT_FLAG_MASK_CONTROL) != 0)
        && (!mods.alt || (flags & K_CG_EVENT_FLAG_MASK_ALTERNATE) != 0)
        && (!mods.shift || (flags & K_CG_EVENT_FLAG_MASK_SHIFT) != 0)
        && (!mods.meta || (flags & K_CG_EVENT_FLAG_MASK_COMMAND) != 0)
}

struct DispatchSlotGuard {
    active: bool,
}

impl DispatchSlotGuard {
    fn acquire() -> Result<Self, PlatformError> {
        if HOTKEY_DISPATCH_SLOT.ensure_single_dispatcher() {
            Ok(Self { active: true })
        } else {
            Err(PlatformError::Hotkey(
                "global hotkey subscription is already active".to_owned(),
            ))
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for DispatchSlotGuard {
    fn drop(&mut self) {
        if self.active {
            HOTKEY_DISPATCH_SLOT.release_dispatcher();
        }
    }
}

struct MacosHotkeySubscription {
    manager: GlobalHotKeyManager,
    toggle_id: u32,
    compact_id: u32,
    pause_id: u32,
    registered: Vec<HotKey>,
}

impl HotkeySubscription for MacosHotkeySubscription {
    fn poll_event(&self) -> Option<HotkeyEventKind> {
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
        None
    }
}

impl Drop for MacosHotkeySubscription {
    fn drop(&mut self) {
        let _ = self.manager.unregister_all(&self.registered);
        HOTKEY_DISPATCH_SLOT.release_dispatcher();
    }
}

fn register_three_slot_hotkeys(
    toggle_spec: &str,
    compact_spec: &str,
    pause_spec: &str,
    required_slot: Option<HotkeyEventKind>,
    on_issue: HotkeyRegistrationIssueCallback,
) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
    let mut slot_guard = DispatchSlotGuard::acquire()?;
    let manager = GlobalHotKeyManager::new()
        .map_err(|err| PlatformError::Hotkey(format!("init hotkey manager failed: {err}")))?;

    while GlobalHotKeyEvent::receiver().try_recv().is_ok() {}

    let plan = plan_and_register_hotkey_slots(
        HotkeySlotSpecs {
            toggle: toggle_spec,
            compact: compact_spec,
            pause: pause_spec,
        },
        required_slot,
        false,
        &on_issue,
        |hk| manager.register(hk).map_err(|err| err.to_string()),
        |regs| {
            let _ = manager.unregister_all(regs);
        },
    )?;

    tracing::debug!(
        registered_slots = plan.registered.len(),
        "registered macOS global hotkeys"
    );
    slot_guard.disarm();
    Ok(Box::new(MacosHotkeySubscription {
        manager,
        toggle_id: plan.toggle_id,
        compact_id: plan.compact_id,
        pause_id: plan.pause_id,
        registered: plan.registered,
    }))
}

/// macOS CoreGraphics / Carbon hotkey backend implementing [`InputBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosInputBackend;

impl MacosInputBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
impl InputBackend for MacosInputBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        let Some(parsed) = cbx_plat_input::parse_hotkey_spec(hotkey_spec) else {
            return false;
        };
        // SAFETY: `CGEventSourceFlagsState` is a thread-safe read-only CoreGraphics query.
        let flags = unsafe {
            objc_ffi::CGEventSourceFlagsState(objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION)
        };
        modifiers_match_cg_flags(parsed.modifiers, flags)
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        let Some(parsed) = cbx_plat_input::parse_hotkey_spec(hotkey_spec) else {
            return false;
        };
        let Some(keycode) = cbx_plat_input::macos_virtual_keycode(parsed.key) else {
            return false;
        };
        // SAFETY: `CGEventSourceKeyState` is a thread-safe read-only CoreGraphics query.
        unsafe {
            objc_ffi::CGEventSourceKeyState(
                objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                keycode,
            )
        }
    }

    fn are_any_modifiers_held(&self) -> bool {
        // SAFETY: `CGEventSourceFlagsState` is a thread-safe read-only CoreGraphics query.
        let flags = unsafe {
            objc_ffi::CGEventSourceFlagsState(objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION)
        };
        let mask = K_CG_EVENT_FLAG_MASK_SHIFT
            | K_CG_EVENT_FLAG_MASK_CONTROL
            | K_CG_EVENT_FLAG_MASK_ALTERNATE
            | K_CG_EVENT_FLAG_MASK_COMMAND;
        (flags & mask) != 0
    }

    fn is_left_mouse_button_down(&self) -> bool {
        // SAFETY: Read-only CoreGraphics primary mouse button query (`0` = left button).
        unsafe {
            objc_ffi::CGEventSourceButtonState(
                objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                0,
            )
        }
    }

    fn is_any_mouse_button_down(&self) -> bool {
        // SAFETY: Read-only CoreGraphics button queries for left (`0`), right (`1`), and middle (`2`).
        unsafe {
            objc_ffi::CGEventSourceButtonState(
                objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                0,
            ) || objc_ffi::CGEventSourceButtonState(
                objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                1,
            ) || objc_ffi::CGEventSourceButtonState(
                objc_ffi::K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION,
                2,
            )
        }
    }

    fn is_accessibility_trusted(&self) -> bool {
        // SAFETY: `AXIsProcessTrusted` takes no arguments and returns macOS Accessibility trust state.
        unsafe { objc_ffi::AXIsProcessTrusted() }
    }

    fn send_native_paste_with_shortcut(
        &self,
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        if !self.is_accessibility_trusted() {
            return Some(Err(PlatformError::Unsupported(
                "macOS Accessibility permission required for auto-paste".to_owned(),
            )));
        }
        Some(objc_ffi::post_key_event(
            cbx_plat_input::MACOS_VK_ANSI_V,
            paste_event_flags_for_shortcut(shortcut),
        ))
    }

    fn send_native_key_tap(&self, key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        if !self.is_accessibility_trusted() {
            return Some(Err(PlatformError::Unsupported(
                "macOS Accessibility permission required for synthetic key taps".to_owned(),
            )));
        }
        Some(objc_ffi::post_key_event(
            simulated_key_to_macos_keycode(key),
            0,
        ))
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        register_three_slot_hotkeys(
            toggle_spec,
            compact_spec,
            pause_spec,
            required_slot,
            on_issue,
        )
    }
}

#[cfg(not(target_os = "macos"))]
impl InputBackend for MacosInputBackend {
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
        Some(Err(PlatformError::Unsupported(
            "cbx-macos-input requires macOS".to_owned(),
        )))
    }

    fn send_native_key_tap(&self, _key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        Some(Err(PlatformError::Unsupported(
            "cbx-macos-input requires macOS".to_owned(),
        )))
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        if cfg!(target_os = "macos") {
            register_three_slot_hotkeys(
                toggle_spec,
                compact_spec,
                pause_spec,
                required_slot,
                on_issue,
            )
        } else {
            Err(PlatformError::Unsupported(
                "cbx-macos-input requires macOS".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use cbx_plat_input::{HotkeyRegistrationIssue, parse_hotkey};

    use super::*;

    #[test]
    fn paste_flags_and_keycodes_match_coregraphics_contract() {
        let cmd_flags = paste_event_flags_for_shortcut(PasteShortcut::PrimaryV);
        assert_eq!(K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND, 0x0000_0008);
        assert_ne!(cmd_flags & K_CG_EVENT_FLAG_MASK_COMMAND, 0);
        assert_ne!(cmd_flags & K_CG_EVENT_FLAG_DEVICE_LEFT_COMMAND, 0);
        assert_eq!(cmd_flags, 0x0010_0008);

        let term_flags = paste_event_flags_for_shortcut(PasteShortcut::CtrlShiftV);
        assert_eq!(
            term_flags,
            K_CG_EVENT_FLAG_MASK_CONTROL | K_CG_EVENT_FLAG_MASK_SHIFT
        );

        let filter = paste_local_events_filter_mask();
        assert_eq!(
            filter & K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_KEYBOARD_EVENTS,
            0
        );
        assert_ne!(filter & K_CG_EVENT_FILTER_MASK_PERMIT_LOCAL_MOUSE_EVENTS, 0);
        assert_ne!(
            filter & K_CG_EVENT_FILTER_MASK_PERMIT_SYSTEM_DEFINED_EVENTS,
            0
        );

        assert_eq!(
            simulated_key_to_macos_keycode(SimulatedKey::Tab),
            MACOS_VK_TAB
        );
        assert_eq!(
            simulated_key_to_macos_keycode(SimulatedKey::Enter),
            MACOS_VK_RETURN
        );

        let mods = HotkeyModifiers {
            ctrl: false,
            alt: false,
            shift: true,
            meta: true,
        };
        assert!(modifiers_match_cg_flags(
            mods,
            K_CG_EVENT_FLAG_MASK_COMMAND | K_CG_EVENT_FLAG_MASK_SHIFT
        ));
        assert!(!modifiers_match_cg_flags(
            mods,
            K_CG_EVENT_FLAG_MASK_COMMAND
        ));
        assert!(!modifiers_match_cg_flags(
            HotkeyModifiers::default(),
            0xFFFF_FFFF
        ));
    }

    #[test]
    fn macos_three_slot_planner_disables_windows_hook_fallback() -> Result<(), PlatformError> {
        let issues: Arc<Mutex<Vec<HotkeyRegistrationIssue>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&issues);
        let cb: HotkeyRegistrationIssueCallback = Arc::new(move |issue| {
            if let Ok(mut guard) = sink.lock() {
                guard.push(issue);
            }
        });

        let pause_id = parse_hotkey("Cmd+Alt+P")?.id();
        let plan = plan_and_register_hotkey_slots(
            HotkeySlotSpecs {
                toggle: "Cmd+Shift+V",
                compact: "Cmd+\\",
                pause: "Cmd+Alt+P",
            },
            Some(HotkeyEventKind::TogglePanelPressed),
            false,
            &cb,
            |hk| {
                if hk.id() == pause_id {
                    Err("shortcut occupied".to_owned())
                } else {
                    Ok(())
                }
            },
            |_| {},
        )?;
        assert_eq!(plan.registered.len(), 2);
        assert!(plan.hook_bindings.is_empty());
        assert_eq!(issues.lock().map(|g| g.len()).unwrap_or(0), 1);
        Ok(())
    }
}
