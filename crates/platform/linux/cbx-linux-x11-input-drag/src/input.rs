//! Linux X11 [`InputBackend`] implementation (`XTestFakeKeyEvent`, `XQueryKeymap`, `global-hotkey`).

use std::sync::atomic::{AtomicU64, Ordering};

use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
use cbx_plat_input::{
    GlobalHotkeyDispatchSlot, HotkeyRegistrationIssueCallback, HotkeySubscription, InputBackend,
    PasteShortcut,
};

/// Standard evdev X11 keycode (`KEY_V (47) + 8 = 55`) used when a non-Latin XKB keyboard layout
/// causes `XKeysymToKeycode(dpy, XK_v)` to return `0`.
pub const EVDEV_FALLBACK_V_KEYCODE: u8 = 55;

/// Resolves the X11 keycode for physical `'v'`, falling back to [`EVDEV_FALLBACK_V_KEYCODE`]
/// whenever `XKeysymToKeycode` reports `0` under a non-Latin XKB layout.
pub const fn resolve_v_keycode(mapped: u8) -> u8 {
    if mapped != 0 {
        mapped
    } else {
        EVDEV_FALLBACK_V_KEYCODE
    }
}

/// Plans the ordered `(keycode, is_press)` XTest sequence for a paste chord.
///
/// Modifiers are pressed before `'v'` and released in strict reverse (LIFO) order so modifiers
/// never remain stuck.
pub fn plan_x11_paste_sequence(
    shortcut: PasteShortcut,
    ctrl_kc: u8,
    shift_kc: Option<u8>,
    v_kc: u8,
) -> Vec<(u8, bool)> {
    match (shortcut, shift_kc) {
        (PasteShortcut::CtrlShiftV, Some(shift)) => vec![
            (ctrl_kc, true),
            (shift, true),
            (v_kc, true),
            (v_kc, false),
            (shift, false),
            (ctrl_kc, false),
        ],
        _ => vec![
            (ctrl_kc, true),
            (v_kc, true),
            (v_kc, false),
            (ctrl_kc, false),
        ],
    }
}

/// Executes a planned paste chord via `emit_key`, guaranteeing that every successfully pressed
/// modifier key is released in LIFO reverse order even if an intermediate injection step fails.
pub fn execute_x11_paste_sequence_with<F>(
    shortcut: PasteShortcut,
    ctrl_kc: u8,
    shift_kc: Option<u8>,
    v_kc: u8,
    mut emit_key: F,
) -> Result<(), PlatformError>
where
    F: FnMut(u8, bool) -> bool,
{
    let sequence = plan_x11_paste_sequence(shortcut, ctrl_kc, shift_kc, v_kc);
    let mut held_stack: Vec<u8> = Vec::with_capacity(3);
    let mut failed = false;

    for (kc, is_press) in sequence {
        if is_press {
            if failed {
                continue;
            }
            if emit_key(kc, true) {
                held_stack.push(kc);
            } else {
                failed = true;
            }
        } else if let Some(pos) = held_stack.iter().rposition(|&held| held == kc) {
            held_stack.remove(pos);
            if !emit_key(kc, false) {
                failed = true;
            }
        }
    }

    while let Some(stuck_kc) = held_stack.pop() {
        let _ = emit_key(stuck_kc, false);
    }

    if failed {
        Err(PlatformError::InputSimulation(
            "XTestFakeKeyEvent paste chord sequence failed".to_owned(),
        ))
    } else {
        Ok(())
    }
}

/// Generation-tracked RAII guard over a [`GlobalHotkeyDispatchSlot`] ensuring that dropping a
/// replaced hotkey subscription never releases the active dispatcher slot of a newer subscription.
pub struct HotkeyDispatchGenerationGuard<'a> {
    slot: &'a GlobalHotkeyDispatchSlot,
    active_gen: &'a AtomicU64,
    generation: u64,
}

impl<'a> HotkeyDispatchGenerationGuard<'a> {
    pub fn claim(
        slot: &'a GlobalHotkeyDispatchSlot,
        active_gen: &'a AtomicU64,
        next_gen: &AtomicU64,
    ) -> Self {
        let generation = next_gen.fetch_add(1, Ordering::AcqRel);
        active_gen.store(generation, Ordering::Release);
        let _ = slot.ensure_single_dispatcher();
        Self {
            slot,
            active_gen,
            generation,
        }
    }

    pub fn is_current(&self) -> bool {
        self.active_gen.load(Ordering::Acquire) == self.generation
    }
}

impl Drop for HotkeyDispatchGenerationGuard<'_> {
    fn drop(&mut self) {
        if self
            .active_gen
            .compare_exchange(self.generation, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.slot.release_dispatcher();
        }
    }
}

/// Isolated Linux X11 physical input state, XTest synthetic paste, and global hotkey backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxX11InputBackend;

impl LinuxX11InputBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::sync::atomic::AtomicU64;

    use cbx_model::{HotkeyEventKind, PlatformError, SimulatedKey};
    use cbx_plat_input::{
        CanonicalKey, GlobalHotkeyDispatchSlot, HotkeyRegistrationIssueCallback, HotkeySlotSpecs,
        HotkeySubscription, PasteShortcut, XK_ALT_L, XK_ALT_R, XK_CONTROL_L, XK_CONTROL_R,
        XK_SHIFT_L, XK_SHIFT_R, XK_SUPER_L, XK_SUPER_R, parse_hotkey_spec,
        plan_and_register_hotkey_slots, x11_keysym_for_key,
    };
    use global_hotkey::hotkey::HotKey;
    use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

    use super::{
        HotkeyDispatchGenerationGuard, execute_x11_paste_sequence_with, resolve_v_keycode,
    };
    use crate::x11_ffi::{
        BUTTON1_MASK, BUTTON2_MASK, BUTTON3_MASK, init_x11_threads_if_available, u64_to_ulong,
        with_x11,
    };

    static HOTKEY_DISPATCH_SLOT: GlobalHotkeyDispatchSlot = GlobalHotkeyDispatchSlot::new();
    static ACTIVE_HOTKEY_GEN: AtomicU64 = AtomicU64::new(0);
    static NEXT_HOTKEY_GEN: AtomicU64 = AtomicU64::new(1);

    fn is_wayland_session_env() -> bool {
        std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var("XDG_SESSION_TYPE")
                .ok()
                .is_some_and(|s| s.eq_ignore_ascii_case("wayland"))
    }

    pub(super) fn is_hotkey_modifier_held(hotkey_spec: &str) -> bool {
        let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
            return false;
        };
        let mods = parsed.modifiers;
        if mods.is_empty() {
            return false;
        }
        with_x11(|conn| {
            let km = conn.read_keymap();
            (!mods.ctrl || conn.keymap_is_any_sym_down(&km, &[XK_CONTROL_L, XK_CONTROL_R]))
                && (!mods.alt || conn.keymap_is_any_sym_down(&km, &[XK_ALT_L, XK_ALT_R]))
                && (!mods.shift || conn.keymap_is_any_sym_down(&km, &[XK_SHIFT_L, XK_SHIFT_R]))
                && (!mods.meta || conn.keymap_is_any_sym_down(&km, &[XK_SUPER_L, XK_SUPER_R]))
        })
        .unwrap_or(false)
    }

    pub(super) fn is_hotkey_main_key_held(hotkey_spec: &str) -> bool {
        let Some(parsed) = parse_hotkey_spec(hotkey_spec) else {
            return false;
        };
        let Some(sym) = x11_keysym_for_key(parsed.key) else {
            return false;
        };
        with_x11(|conn| {
            let km = conn.read_keymap();
            conn.keymap_is_any_sym_down(&km, &[sym])
        })
        .unwrap_or(false)
    }

    pub(super) fn are_any_modifiers_held() -> bool {
        with_x11(|conn| {
            let km = conn.read_keymap();
            conn.keymap_is_any_sym_down(
                &km,
                &[
                    XK_CONTROL_L,
                    XK_CONTROL_R,
                    XK_ALT_L,
                    XK_ALT_R,
                    XK_SHIFT_L,
                    XK_SHIFT_R,
                    XK_SUPER_L,
                    XK_SUPER_R,
                ],
            )
        })
        .unwrap_or(false)
    }

    pub(super) fn is_left_mouse_button_down() -> bool {
        with_x11(|conn| {
            conn.query_pointer_mask()
                .is_none_or(|mask| (mask & BUTTON1_MASK) != 0)
        })
        .unwrap_or(true)
    }

    pub(super) fn is_any_mouse_button_down() -> bool {
        with_x11(|conn| {
            conn.query_pointer_mask()
                .is_some_and(|mask| (mask & (BUTTON1_MASK | BUTTON2_MASK | BUTTON3_MASK)) != 0)
        })
        .unwrap_or(false)
    }

    pub(super) fn send_native_paste_with_shortcut(
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        if is_wayland_session_env() {
            return Some(Err(PlatformError::Unsupported(
                "Wayland session blocks XTest synthetic paste".to_owned(),
            )));
        }

        let res = with_x11(|conn| {
            if !conn.xtest_supported() {
                return Err(PlatformError::Unsupported(
                    "libXtst.so.6 or XTEST extension is unavailable".to_owned(),
                ));
            }

            let ctrl_kc = match conn.keysym_to_keycode(u64_to_ulong(XK_CONTROL_L)) {
                0 => conn.keysym_to_keycode(u64_to_ulong(XK_CONTROL_R)),
                kc => kc,
            };
            if ctrl_kc == 0 {
                return Err(PlatformError::InputSimulation(
                    "failed to resolve X11 keycode for Control modifier".to_owned(),
                ));
            }

            let shift_kc = if shortcut == PasteShortcut::CtrlShiftV {
                let kc = match conn.keysym_to_keycode(u64_to_ulong(XK_SHIFT_L)) {
                    0 => conn.keysym_to_keycode(u64_to_ulong(XK_SHIFT_R)),
                    kc => kc,
                };
                if kc == 0 {
                    return Err(PlatformError::InputSimulation(
                        "failed to resolve X11 keycode for Shift modifier".to_owned(),
                    ));
                }
                Some(kc)
            } else {
                None
            };

            let Some(v_sym) = x11_keysym_for_key(CanonicalKey::KeyV) else {
                return Err(PlatformError::InputSimulation(
                    "missing X11 keysym mapping for KeyV".to_owned(),
                ));
            };
            let v_kc = resolve_v_keycode(conn.keysym_to_keycode(u64_to_ulong(v_sym)));

            let outcome = execute_x11_paste_sequence_with(
                shortcut,
                ctrl_kc,
                shift_kc,
                v_kc,
                |kc, is_press| conn.xtest_fake_key(kc, is_press),
            );
            conn.sync();
            outcome
        });

        Some(res.unwrap_or_else(|| {
            Err(PlatformError::Unsupported(
                "X11 display unavailable for synthetic paste".to_owned(),
            ))
        }))
    }

    pub(super) fn send_native_key_tap(key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        if is_wayland_session_env() {
            return Some(Err(PlatformError::Unsupported(
                "Wayland session blocks XTest synthetic key taps".to_owned(),
            )));
        }

        let canonical = match key {
            SimulatedKey::Tab => CanonicalKey::Tab,
            SimulatedKey::Enter => CanonicalKey::Enter,
        };

        let res = with_x11(|conn| {
            if !conn.xtest_supported() {
                return Err(PlatformError::Unsupported(
                    "libXtst.so.6 or XTEST extension is unavailable".to_owned(),
                ));
            }

            let Some(sym) = x11_keysym_for_key(canonical) else {
                return Err(PlatformError::InputSimulation(
                    "missing X11 keysym mapping for simulated key".to_owned(),
                ));
            };
            let kc = conn.keysym_to_keycode(u64_to_ulong(sym));
            if kc == 0 {
                return Err(PlatformError::InputSimulation(
                    "failed to resolve X11 keycode for simulated key".to_owned(),
                ));
            }

            if !conn.xtest_fake_key(kc, true) {
                return Err(PlatformError::InputSimulation(
                    "XTestFakeKeyEvent key press failed".to_owned(),
                ));
            }
            let released = conn.xtest_fake_key(kc, false);
            conn.sync();

            if released {
                Ok(())
            } else {
                Err(PlatformError::InputSimulation(
                    "XTestFakeKeyEvent key release failed".to_owned(),
                ))
            }
        });

        Some(res.unwrap_or_else(|| {
            Err(PlatformError::Unsupported(
                "X11 display unavailable for synthetic key tap".to_owned(),
            ))
        }))
    }

    struct X11HotkeySubscription {
        manager: GlobalHotKeyManager,
        toggle_id: u32,
        compact_id: u32,
        pause_id: u32,
        registered: Vec<HotKey>,
        guard: HotkeyDispatchGenerationGuard<'static>,
    }

    impl HotkeySubscription for X11HotkeySubscription {
        fn poll_event(&self) -> Option<HotkeyEventKind> {
            if !self.guard.is_current() {
                return None;
            }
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

    impl Drop for X11HotkeySubscription {
        fn drop(&mut self) {
            let _ = self.manager.unregister_all(&self.registered);
        }
    }

    pub(super) fn register_hotkeys(
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        init_x11_threads_if_available();
        let manager = GlobalHotKeyManager::new().map_err(|err| {
            PlatformError::Hotkey(format!("init X11 hotkey manager failed: {err}"))
        })?;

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

        let guard = HotkeyDispatchGenerationGuard::claim(
            &HOTKEY_DISPATCH_SLOT,
            &ACTIVE_HOTKEY_GEN,
            &NEXT_HOTKEY_GEN,
        );
        while GlobalHotKeyEvent::receiver().try_recv().is_ok() {}

        Ok(Box::new(X11HotkeySubscription {
            manager,
            toggle_id: plan.toggle_id,
            compact_id: plan.compact_id,
            pause_id: plan.pause_id,
            registered: plan.registered,
            guard,
        }))
    }
}

impl InputBackend for LinuxX11InputBackend {
    fn is_hotkey_modifier_held(&self, hotkey_spec: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_hotkey_modifier_held(hotkey_spec)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = hotkey_spec;
            false
        }
    }

    fn is_hotkey_main_key_held(&self, hotkey_spec: &str) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_hotkey_main_key_held(hotkey_spec)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = hotkey_spec;
            false
        }
    }

    fn are_any_modifiers_held(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::are_any_modifiers_held()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn is_left_mouse_button_down(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_left_mouse_button_down()
        }
        #[cfg(not(target_os = "linux"))]
        {
            true
        }
    }

    fn is_any_mouse_button_down(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            imp::is_any_mouse_button_down()
        }
        #[cfg(not(target_os = "linux"))]
        {
            false
        }
    }

    fn is_accessibility_trusted(&self) -> bool {
        true
    }

    fn send_native_paste_with_shortcut(
        &self,
        shortcut: PasteShortcut,
    ) -> Option<Result<(), PlatformError>> {
        #[cfg(target_os = "linux")]
        {
            imp::send_native_paste_with_shortcut(shortcut)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = shortcut;
            Some(Err(PlatformError::Unsupported(
                "Linux XTest backend unavailable on non-Linux target".to_owned(),
            )))
        }
    }

    fn send_native_key_tap(&self, key: SimulatedKey) -> Option<Result<(), PlatformError>> {
        #[cfg(target_os = "linux")]
        {
            imp::send_native_key_tap(key)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = key;
            Some(Err(PlatformError::Unsupported(
                "Linux XTest backend unavailable on non-Linux target".to_owned(),
            )))
        }
    }

    fn register_hotkeys(
        &self,
        toggle_spec: &str,
        compact_spec: &str,
        pause_spec: &str,
        required_slot: Option<HotkeyEventKind>,
        on_issue: HotkeyRegistrationIssueCallback,
    ) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
        #[cfg(target_os = "linux")]
        {
            imp::register_hotkeys(
                toggle_spec,
                compact_spec,
                pause_spec,
                required_slot,
                on_issue,
            )
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (
                toggle_spec,
                compact_spec,
                pause_spec,
                required_slot,
                on_issue,
            );
            Err(PlatformError::Unsupported(
                "Linux X11 global hotkeys are only available on Linux".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use cbx_plat_input::{HotkeySlotSpecs, parse_hotkey, plan_and_register_hotkey_slots};

    use super::*;

    #[test]
    fn resolve_v_keycode_falls_back_to_evdev_55_on_non_latin_layout() {
        assert_eq!(resolve_v_keycode(0), EVDEV_FALLBACK_V_KEYCODE);
        assert_eq!(resolve_v_keycode(0), 55);
        assert_eq!(resolve_v_keycode(55), 55);
        assert_eq!(resolve_v_keycode(61), 61);
    }

    #[test]
    fn paste_key_sequence_releases_modifiers_in_lifo_order_even_on_partial_failure() {
        let ctrl = 37;
        let shift = 50;
        let v = resolve_v_keycode(0);

        assert_eq!(
            plan_x11_paste_sequence(PasteShortcut::PrimaryV, ctrl, None, v),
            vec![(37, true), (55, true), (55, false), (37, false)]
        );
        assert_eq!(
            plan_x11_paste_sequence(PasteShortcut::CtrlShiftV, ctrl, Some(shift), v),
            vec![
                (37, true),
                (50, true),
                (55, true),
                (55, false),
                (50, false),
                (37, false),
            ]
        );

        // Simulate failure when pressing 'v' after Ctrl and Shift are already held down.
        let mut events = Vec::new();
        let res = execute_x11_paste_sequence_with(
            PasteShortcut::CtrlShiftV,
            ctrl,
            Some(shift),
            v,
            |kc, press| {
                events.push((kc, press));
                !(kc == v && press)
            },
        );
        assert!(res.is_err());
        // Shift and Ctrl must still be released in strict reverse order so modifiers never stick.
        assert_eq!(
            events,
            vec![(37, true), (50, true), (55, true), (50, false), (37, false)]
        );
    }

    #[test]
    fn x11_slot_registration_disables_windows_hook_fallback_and_tracks_generations()
    -> Result<(), PlatformError> {
        let issues = Arc::new(Mutex::new(Vec::new()));
        let issues_sink = Arc::clone(&issues);
        let cb: HotkeyRegistrationIssueCallback = Arc::new(move |issue| {
            if let Ok(mut g) = issues_sink.lock() {
                g.push(issue);
            }
        });

        let pause_id = parse_hotkey("Ctrl+Alt+P")?.id();
        let plan = plan_and_register_hotkey_slots(
            HotkeySlotSpecs {
                toggle: "Alt+V",
                compact: "Ctrl+\\",
                pause: "Ctrl+Alt+P",
            },
            Some(HotkeyEventKind::TogglePanelPressed),
            false,
            &cb,
            |hk| {
                if hk.id() == pause_id {
                    Err("grabbed by another X11 client".to_owned())
                } else {
                    Ok(())
                }
            },
            |_| {},
        )?;
        assert_eq!(plan.registered.len(), 2);
        assert!(plan.hook_bindings.is_empty());
        assert_eq!(issues.lock().map(|g| g.len()).unwrap_or(0), 1);

        let slot = GlobalHotkeyDispatchSlot::new();
        let active_gen = AtomicU64::new(0);
        let next_gen = AtomicU64::new(1);
        let g1 = HotkeyDispatchGenerationGuard::claim(&slot, &active_gen, &next_gen);
        let g2 = HotkeyDispatchGenerationGuard::claim(&slot, &active_gen, &next_gen);
        assert!(!g1.is_current());
        assert!(g2.is_current());
        drop(g1);
        assert!(g2.is_current());
        assert!(!slot.ensure_single_dispatcher());
        drop(g2);
        assert!(slot.ensure_single_dispatcher());
        slot.release_dispatcher();
        Ok(())
    }
}
