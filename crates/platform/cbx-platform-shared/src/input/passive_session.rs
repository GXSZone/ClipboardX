//! Lock-free handle-bound session state machine and hook-stream logical modifier tracker for
//! non-activating passive-overlay keyboard capture.
//!
//! Solves five interlocking OS low-level keyboard hook challenges simultaneously:
//! 1. **Zero-Mutex Handle-Bound Liveness**: Commits the exact native `HWND` token into an
//!    `AtomicUsize` so `WH_KEYBOARD_LL` validates `IsWindow && IsWindowVisible` in O(1) without
//!    touching a `Mutex` or suffering heuristic `EnumWindows` false-negative disarms.
//! 2. **Hook-Stream Logical Modifier Tracking (`HookStreamModifierTracker`)**: Tracks modifier
//!    `KEYDOWN`/`KEYUP` transitions observed in the hook stream itself (across hardware events and
//!    external remapper `LLKHF_INJECTED` events) with one-way stuck-key hardware reconciliation,
//!    preventing physical layer modifiers held for keyboard remapping utilities (PowerToys, AHK,
//!    Kanata) from corrupting injected `Up`/`Down`/`Tab` navigation keys.
//! 3. **Monotonic Summon-Chord Residual Mask**: Records modifiers held when the summon shortcut
//!    fires (`Alt+/`, `Win+V`) and clears each bit monotonically via `fetch_and` as the user lifts
//!    their fingers, allowing immediate `Down`/`Up`/`Tab` taps under `SmartHybrid` before physical
//!    modifier release completes without ever intercepting subsequent intentional `Alt+Tab`.
//! 4. **Zero-Gap Hook Pre-Arm**: Pre-arms `SummonPending` directly inside `WH_KEYBOARD_LL` on the
//!    exact microsecond a summon shortcut is intercepted while the panel is hidden, eliminating
//!    any asynchronous wakeup window between hotkey press and UI summon.
//! 5. **Strict Fail-Open Hardware Safety**: Automatically fails open if asynchronous window
//!    showing stalls past [`PASSIVE_SUMMON_VISIBILITY_GRACE_MS`] or once the committed native
//!    window hides/destroys.

use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};

use crate::HotkeyModifiers;
use crate::window_identity::KeyInjectionKind;

/// Monotonic non-zero session token identifying one passive-overlay summon generation (`0` = none).
pub type PassiveOverlayEpoch = u64;

/// Maximum duration (milliseconds) a newly armed summon session may wait for native window
/// visibility before failing open automatically inside the low-level keyboard hook.
pub const PASSIVE_SUMMON_VISIBILITY_GRACE_MS: u64 = 1_500;

/// Freshness window (milliseconds) during which UI-thread `arm_summon_at` inherits the summon
/// chord modifiers captured inside the low-level keyboard hook.
pub const RECENT_SUMMON_MODIFIER_INHERIT_MS: u64 = 600;

const EPOCH_BITS: u32 = 62;
const EPOCH_MASK: u64 = (1u64 << EPOCH_BITS) - 1;
const PHASE_DISARMED: u64 = 0;
const PHASE_SUMMON_PENDING: u64 = 1u64 << EPOCH_BITS;
const PHASE_ACTIVE: u64 = 2u64 << EPOCH_BITS;

const MOD_BIT_CTRL: u8 = 1 << 0;
const MOD_BIT_ALT: u8 = 1 << 1;
const MOD_BIT_SHIFT: u8 = 1 << 2;
const MOD_BIT_META: u8 = 1 << 3;

const SIDE_LCTRL: u8 = 1 << 0;
const SIDE_RCTRL: u8 = 1 << 1;
const SIDE_LALT: u8 = 1 << 2;
const SIDE_RALT: u8 = 1 << 3;
const SIDE_LSHIFT: u8 = 1 << 4;
const SIDE_RSHIFT: u8 = 1 << 5;
const SIDE_LWIN: u8 = 1 << 6;
const SIDE_RWIN: u8 = 1 << 7;

const SIDE_CTRL_ANY: u8 = SIDE_LCTRL | SIDE_RCTRL;
const SIDE_ALT_ANY: u8 = SIDE_LALT | SIDE_RALT;
const SIDE_SHIFT_ANY: u8 = SIDE_LSHIFT | SIDE_RSHIFT;
const SIDE_META_ANY: u8 = SIDE_LWIN | SIDE_RWIN;

const VK_SHIFT_GENERIC: u32 = 0x10;
const VK_CONTROL_GENERIC: u32 = 0x11;
const VK_MENU_GENERIC: u32 = 0x12;
const VK_LWIN_VK: u32 = 0x5B;
const VK_RWIN_VK: u32 = 0x5C;
const VK_LSHIFT_VK: u32 = 0xA0;
const VK_RSHIFT_VK: u32 = 0xA1;
const VK_LCONTROL_VK: u32 = 0xA2;
const VK_RCONTROL_VK: u32 = 0xA3;
const VK_LMENU_VK: u32 = 0xA4;
const VK_RMENU_VK: u32 = 0xA5;

/// Encodes [`HotkeyModifiers`] into a compact 4-bit mask for atomic bitwise operations.
pub const fn encode_hotkey_modifiers(mods: HotkeyModifiers) -> u8 {
    let mut out = 0u8;
    if mods.ctrl {
        out |= MOD_BIT_CTRL;
    }
    if mods.alt {
        out |= MOD_BIT_ALT;
    }
    if mods.shift {
        out |= MOD_BIT_SHIFT;
    }
    if mods.meta {
        out |= MOD_BIT_META;
    }
    out
}

/// Decodes a 4-bit mask back into [`HotkeyModifiers`].
pub const fn decode_hotkey_modifiers(mask: u8) -> HotkeyModifiers {
    HotkeyModifiers {
        ctrl: (mask & MOD_BIT_CTRL) != 0,
        alt: (mask & MOD_BIT_ALT) != 0,
        shift: (mask & MOD_BIT_SHIFT) != 0,
        meta: (mask & MOD_BIT_META) != 0,
    }
}

/// Thread-local logical modifier tracker driven by the low-level keyboard hook event stream.
///
/// Unlike raw `GetAsyncKeyState` queries (which reflect asynchronous hardware key state even when
/// a keyboard remapper running ahead in `WH_KEYBOARD_LL` swallowed a physical modifier or injected
/// synthetic modifier releases via `SendInput`), this tracker derives logical modifiers directly
/// from the hook stream while performing one-way stuck-key release reconciliation on genuine
/// hardware events so secure desktop switches (`Win+L` / UAC) never leave phantom stuck modifiers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HookStreamModifierTracker {
    sides: u8,
}

impl HookStreamModifierTracker {
    pub const fn new() -> Self {
        Self { sides: 0 }
    }

    /// Resets tracked modifier state, optionally seeding from current physical hardware state when
    /// freshly installing or re-anchoring the hook.
    pub fn reset_from_hardware(&mut self, hw_down: HotkeyModifiers) {
        let mut mask = 0u8;
        if hw_down.ctrl {
            mask |= SIDE_LCTRL;
        }
        if hw_down.alt {
            mask |= SIDE_LALT;
        }
        if hw_down.shift {
            mask |= SIDE_LSHIFT;
        }
        if hw_down.meta {
            mask |= SIDE_LWIN;
        }
        self.sides = mask;
    }

    pub const fn current_modifiers(self) -> HotkeyModifiers {
        HotkeyModifiers {
            ctrl: (self.sides & SIDE_CTRL_ANY) != 0,
            alt: (self.sides & SIDE_ALT_ANY) != 0,
            shift: (self.sides & SIDE_SHIFT_ANY) != 0,
            meta: (self.sides & SIDE_META_ANY) != 0,
        }
    }

    /// Advances logical modifier state for an incoming low-level hook event and returns the
    /// effective logical [`HotkeyModifiers`] active for this event.
    pub fn observe_key(
        &mut self,
        vk: u32,
        is_key_down: bool,
        injection: KeyInjectionKind,
        hw_down: HotkeyModifiers,
    ) -> HotkeyModifiers {
        if injection.is_self_synthesized() {
            return self.current_modifiers();
        }

        // One-way stuck-key reconciliation on genuine hardware events: if a modifier category was
        // previously latched down in our hook stream, yet the OS hardware table confirms the key
        // is now physically up (e.g. KEYUP was consumed across a UAC/lock-screen desktop switch),
        // clear the stale latch before evaluating the incoming hardware key.
        if matches!(injection, KeyInjectionKind::Hardware) {
            if (self.sides & SIDE_CTRL_ANY) != 0
                && !hw_down.ctrl
                && !matches!(vk, VK_CONTROL_GENERIC | VK_LCONTROL_VK | VK_RCONTROL_VK)
            {
                self.sides &= !SIDE_CTRL_ANY;
            }
            if (self.sides & SIDE_ALT_ANY) != 0
                && !hw_down.alt
                && !matches!(vk, VK_MENU_GENERIC | VK_LMENU_VK | VK_RMENU_VK)
            {
                self.sides &= !SIDE_ALT_ANY;
            }
            if (self.sides & SIDE_SHIFT_ANY) != 0
                && !hw_down.shift
                && !matches!(vk, VK_SHIFT_GENERIC | VK_LSHIFT_VK | VK_RSHIFT_VK)
            {
                self.sides &= !SIDE_SHIFT_ANY;
            }
            if (self.sides & SIDE_META_ANY) != 0
                && !hw_down.meta
                && !matches!(vk, VK_LWIN_VK | VK_RWIN_VK)
            {
                self.sides &= !SIDE_META_ANY;
            }
        }

        let (set_bits, clear_bits, hw_still_down) = match vk {
            VK_LCONTROL_VK => (SIDE_LCTRL, SIDE_LCTRL, hw_down.ctrl),
            VK_RCONTROL_VK => (SIDE_RCTRL, SIDE_RCTRL, hw_down.ctrl),
            VK_CONTROL_GENERIC => (SIDE_LCTRL, SIDE_CTRL_ANY, hw_down.ctrl),
            VK_LMENU_VK => (SIDE_LALT, SIDE_LALT, hw_down.alt),
            VK_RMENU_VK => (SIDE_RALT, SIDE_RALT, hw_down.alt),
            VK_MENU_GENERIC => (SIDE_LALT, SIDE_ALT_ANY, hw_down.alt),
            VK_LSHIFT_VK => (SIDE_LSHIFT, SIDE_LSHIFT, hw_down.shift),
            VK_RSHIFT_VK => (SIDE_RSHIFT, SIDE_RSHIFT, hw_down.shift),
            VK_SHIFT_GENERIC => (SIDE_LSHIFT, SIDE_SHIFT_ANY, hw_down.shift),
            VK_LWIN_VK => (SIDE_LWIN, SIDE_LWIN, hw_down.meta),
            VK_RWIN_VK => (SIDE_RWIN, SIDE_RWIN, hw_down.meta),
            _ => (0, 0, false),
        };

        if set_bits != 0 {
            if is_key_down {
                self.sides |= set_bits;
            } else {
                self.sides &= !clear_bits;
                if matches!(injection, KeyInjectionKind::Hardware) && !hw_still_down {
                    let category = if (clear_bits & SIDE_CTRL_ANY) != 0 {
                        SIDE_CTRL_ANY
                    } else if (clear_bits & SIDE_ALT_ANY) != 0 {
                        SIDE_ALT_ANY
                    } else if (clear_bits & SIDE_SHIFT_ANY) != 0 {
                        SIDE_SHIFT_ANY
                    } else {
                        SIDE_META_ANY
                    };
                    self.sides &= !category;
                }
            }
        }

        self.current_modifiers()
    }
}

/// Observable lifecycle state of a [`PassiveOverlaySession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassiveSessionPhase {
    Disarmed,
    SummonPending {
        epoch: PassiveOverlayEpoch,
        armed_at_ms: u64,
        residual_mods: HotkeyModifiers,
    },
    Active {
        epoch: PassiveOverlayEpoch,
        bound_hwnd: usize,
        residual_mods: HotkeyModifiers,
    },
}

/// Outcome of evaluating [`PassiveOverlaySession::evaluate_hook_tick`] inside a low-level key hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassiveHookSessionEval {
    /// Whether passive-overlay navigation keys should be intercepted and routed to the panel.
    pub active: bool,
    /// `true` when the hook just transitioned the session to `Disarmed` due to a fail-open
    /// condition (bound native window hidden/destroyed after commit, or summon grace expired).
    pub fail_open_disarmed: bool,
    /// Any summon-chord modifiers that have NOT yet been released since the panel was summoned.
    pub residual_mods: HotkeyModifiers,
}

impl PassiveHookSessionEval {
    pub const INACTIVE: Self = Self {
        active: false,
        fail_open_disarmed: false,
        residual_mods: HotkeyModifiers::NONE,
    };
    pub const FAIL_OPEN_DISARMED: Self = Self {
        active: false,
        fail_open_disarmed: true,
        residual_mods: HotkeyModifiers::NONE,
    };
}

/// Lock-free, handle-bound atomic session coordinating passive-overlay keyboard capture across UI
/// shell transitions and real-time OS keyboard hook callbacks.
#[derive(Debug)]
pub struct PassiveOverlaySession {
    packed: AtomicU64,
    armed_at_ms: AtomicU64,
    bound_hwnd: AtomicUsize,
    residual_mods: AtomicU8,
    recent_summon_mods: AtomicU8,
    recent_summon_ms: AtomicU64,
    next_epoch: AtomicU64,
}

impl Default for PassiveOverlaySession {
    fn default() -> Self {
        Self::new()
    }
}

impl PassiveOverlaySession {
    pub const fn new() -> Self {
        Self {
            packed: AtomicU64::new(PHASE_DISARMED),
            armed_at_ms: AtomicU64::new(0),
            bound_hwnd: AtomicUsize::new(0),
            residual_mods: AtomicU8::new(0),
            recent_summon_mods: AtomicU8::new(0),
            recent_summon_ms: AtomicU64::new(0),
            next_epoch: AtomicU64::new(1),
        }
    }

    fn mint_epoch(&self) -> PassiveOverlayEpoch {
        loop {
            let raw = self.next_epoch.fetch_add(1, Ordering::Relaxed) & EPOCH_MASK;
            if raw != 0 {
                return raw;
            }
        }
    }

    /// Snapshot of the current session phase for diagnostics and deterministic unit testing.
    pub fn phase(&self) -> PassiveSessionPhase {
        let cur = self.packed.load(Ordering::Acquire);
        let phase = cur & !EPOCH_MASK;
        let epoch = cur & EPOCH_MASK;
        if epoch == 0 || phase == PHASE_DISARMED {
            return PassiveSessionPhase::Disarmed;
        }
        let residual_mods = decode_hotkey_modifiers(self.residual_mods.load(Ordering::Acquire));
        match phase {
            PHASE_SUMMON_PENDING => PassiveSessionPhase::SummonPending {
                epoch,
                armed_at_ms: self.armed_at_ms.load(Ordering::Relaxed),
                residual_mods,
            },
            PHASE_ACTIVE => PassiveSessionPhase::Active {
                epoch,
                bound_hwnd: self.bound_hwnd.load(Ordering::Acquire),
                residual_mods,
            },
            _ => PassiveSessionPhase::Disarmed,
        }
    }

    /// Records the modifiers of a summon hotkey intercepted inside `WH_KEYBOARD_LL` and, when
    /// `allow_immediate_pre_arm` is `true` (panel currently hidden) and the session is `Disarmed`,
    /// atomically pre-arms `SummonPending` at zero latency so rapid navigation keys pressed before
    /// the UI thread runs `ensure_window` are captured without loss.
    pub fn on_summon_hotkey_in_hook(
        &self,
        now_ms: u64,
        summon_mods: HotkeyModifiers,
        allow_immediate_pre_arm: bool,
    ) {
        let mod_bits = encode_hotkey_modifiers(summon_mods);
        self.recent_summon_mods.store(mod_bits, Ordering::Relaxed);
        self.recent_summon_ms.store(now_ms, Ordering::Release);

        if !allow_immediate_pre_arm {
            return;
        }
        let cur = self.packed.load(Ordering::Acquire);
        if (cur & !EPOCH_MASK) != PHASE_DISARMED {
            return;
        }
        let epoch = self.mint_epoch();
        self.armed_at_ms.store(now_ms, Ordering::Relaxed);
        self.bound_hwnd.store(0, Ordering::Relaxed);
        self.residual_mods.store(mod_bits, Ordering::Release);
        let _ = self.packed.compare_exchange(
            cur,
            PHASE_SUMMON_PENDING | epoch,
            Ordering::AcqRel,
            Ordering::Relaxed,
        );
    }

    /// Arms a new `SummonPending` generation stamped at `now_ms` with currently held `held_mods`
    /// (automatically unioned with any fresh summon-hotkey modifiers observed in `WH_KEYBOARD_LL`
    /// within [`RECENT_SUMMON_MODIFIER_INHERIT_MS`]), returning its unique epoch.
    pub fn arm_summon_at(&self, now_ms: u64, held_mods: HotkeyModifiers) -> PassiveOverlayEpoch {
        let epoch = self.mint_epoch();
        let mut mod_bits = encode_hotkey_modifiers(held_mods);
        let recent_ms = self.recent_summon_ms.load(Ordering::Acquire);
        if recent_ms != 0 && now_ms.saturating_sub(recent_ms) <= RECENT_SUMMON_MODIFIER_INHERIT_MS {
            mod_bits |= self.recent_summon_mods.load(Ordering::Relaxed);
        }
        let prev_phase = self.packed.load(Ordering::Acquire) & !EPOCH_MASK;
        if prev_phase == PHASE_SUMMON_PENDING {
            mod_bits |= self.residual_mods.load(Ordering::Acquire);
        }
        self.armed_at_ms.store(now_ms, Ordering::Relaxed);
        self.bound_hwnd.store(0, Ordering::Relaxed);
        self.residual_mods.store(mod_bits, Ordering::Release);
        self.packed
            .store(PHASE_SUMMON_PENDING | epoch, Ordering::Release);
        epoch
    }

    /// Promotes `epoch` from `SummonPending` to `Active` bound to the exact native `hwnd` once
    /// `ShowWindow(SW_SHOWNOACTIVATE)` has completed.
    ///
    /// Stale epochs (from superseded summons or after [`Self::disarm`]) are rejected atomically.
    pub fn commit_visible_hwnd(&self, epoch: PassiveOverlayEpoch, hwnd: usize) -> bool {
        let masked = epoch & EPOCH_MASK;
        if masked == 0 || hwnd == 0 {
            return false;
        }
        let pending = PHASE_SUMMON_PENDING | masked;
        let active = PHASE_ACTIVE | masked;
        let cur = self.packed.load(Ordering::Acquire);
        if cur == active {
            self.bound_hwnd.store(hwnd, Ordering::Release);
            return true;
        }
        if cur != pending {
            return false;
        }
        self.bound_hwnd.store(hwnd, Ordering::Release);
        match self
            .packed
            .compare_exchange(pending, active, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(actual) => actual == active,
        }
    }

    /// Unconditionally disarms passive-overlay capture, returning `true` if a session was active.
    pub fn disarm(&self) -> bool {
        self.residual_mods.store(0, Ordering::Release);
        self.bound_hwnd.store(0, Ordering::Release);
        self.packed.swap(PHASE_DISARMED, Ordering::AcqRel) != PHASE_DISARMED
    }

    /// Evaluates whether passive-overlay keyboard routing is active inside an OS keyboard hook.
    ///
    /// Fast-paths in a single `Acquire` load when disarmed so normal background typing incurs zero
    /// Win32 window-visibility or timer syscalls and zero `Mutex` acquisitions.
    pub fn evaluate_hook_tick<V, T>(
        &self,
        injection: KeyInjectionKind,
        logical_mods: HotkeyModifiers,
        fallback_main_hwnd: usize,
        is_hwnd_visible: V,
        now_ms: T,
    ) -> PassiveHookSessionEval
    where
        V: FnOnce(usize) -> bool,
        T: FnOnce() -> u64,
    {
        let cur = self.packed.load(Ordering::Acquire);
        let phase = cur & !EPOCH_MASK;
        let epoch = cur & EPOCH_MASK;
        if phase == PHASE_DISARMED || epoch == 0 {
            return PassiveHookSessionEval::INACTIVE;
        }

        if injection.is_self_synthesized() {
            let residual_mods = decode_hotkey_modifiers(self.residual_mods.load(Ordering::Acquire));
            return PassiveHookSessionEval {
                active: true,
                fail_open_disarmed: false,
                residual_mods,
            };
        }

        // Monotonically clear any summon-chord modifier bit whose logical state is now released.
        let active_mod_bits = encode_hotkey_modifiers(logical_mods);
        let prev_residual = self
            .residual_mods
            .fetch_and(active_mod_bits, Ordering::AcqRel);
        let residual_mods = decode_hotkey_modifiers(prev_residual & active_mod_bits);

        let committed_hwnd = self.bound_hwnd.load(Ordering::Acquire);
        let target_hwnd = if committed_hwnd != 0 {
            committed_hwnd
        } else {
            fallback_main_hwnd
        };
        let visible = target_hwnd != 0 && is_hwnd_visible(target_hwnd);

        match phase {
            PHASE_SUMMON_PENDING => {
                if visible {
                    if committed_hwnd == 0 {
                        self.bound_hwnd.store(target_hwnd, Ordering::Release);
                    }
                    let _ = self.packed.compare_exchange(
                        cur,
                        PHASE_ACTIVE | epoch,
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                    );
                    return PassiveHookSessionEval {
                        active: true,
                        fail_open_disarmed: false,
                        residual_mods,
                    };
                }
                let armed_ms = self.armed_at_ms.load(Ordering::Relaxed);
                let elapsed = now_ms().saturating_sub(armed_ms);
                if elapsed < PASSIVE_SUMMON_VISIBILITY_GRACE_MS {
                    PassiveHookSessionEval {
                        active: true,
                        fail_open_disarmed: false,
                        residual_mods,
                    }
                } else {
                    let disarmed = self
                        .packed
                        .compare_exchange(cur, PHASE_DISARMED, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok();
                    if disarmed {
                        self.residual_mods.store(0, Ordering::Release);
                        self.bound_hwnd.store(0, Ordering::Release);
                        PassiveHookSessionEval::FAIL_OPEN_DISARMED
                    } else {
                        PassiveHookSessionEval::INACTIVE
                    }
                }
            }
            PHASE_ACTIVE => {
                if visible {
                    PassiveHookSessionEval {
                        active: true,
                        fail_open_disarmed: false,
                        residual_mods,
                    }
                } else {
                    let disarmed = self
                        .packed
                        .compare_exchange(cur, PHASE_DISARMED, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok();
                    if disarmed {
                        self.residual_mods.store(0, Ordering::Release);
                        self.bound_hwnd.store(0, Ordering::Release);
                        PassiveHookSessionEval::FAIL_OPEN_DISARMED
                    } else {
                        PassiveHookSessionEval::INACTIVE
                    }
                }
            }
            _ => PassiveHookSessionEval::INACTIVE,
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_domain::{
        PassivePanelKeyEvent, ShortcutAction, classify_passive_overlay_key_with_residual,
    };
    use proptest::prelude::*;

    use super::*;

    const ALT_ONLY: HotkeyModifiers = HotkeyModifiers {
        ctrl: false,
        alt: true,
        shift: false,
        meta: false,
    };

    const WIN_ONLY: HotkeyModifiers = HotkeyModifiers {
        ctrl: false,
        alt: false,
        shift: false,
        meta: true,
    };

    #[test]
    fn counterexample_issue63_smart_hybrid_alt_slash_and_win_v_route_nav_while_modifier_still_releasing()
     {
        for summon_mods in [ALT_ONLY, WIN_ONLY] {
            let session = PassiveOverlaySession::new();
            session.on_summon_hotkey_in_hook(1_000, summon_mods, true);

            let eval = session.evaluate_hook_tick(
                KeyInjectionKind::Hardware,
                summon_mods,
                0,
                |_| false,
                || 1_008,
            );
            assert!(eval.active);
            assert_eq!(eval.residual_mods, summon_mods);

            for (key, expected) in [
                ("Down", ShortcutAction::SelectNext),
                ("Up", ShortcutAction::SelectPrev),
                ("Tab", ShortcutAction::NextFilterTab),
            ] {
                let routed = classify_passive_overlay_key_with_residual(
                    key,
                    summon_mods.ctrl && !summon_mods.alt,
                    summon_mods.shift,
                    summon_mods.alt && !summon_mods.ctrl,
                    summon_mods.meta,
                    eval.residual_mods.ctrl && !eval.residual_mods.alt,
                    eval.residual_mods.shift,
                    eval.residual_mods.alt && !eval.residual_mods.ctrl,
                    eval.residual_mods.meta,
                );
                assert_eq!(
                    routed,
                    Some(PassivePanelKeyEvent::Action(expected)),
                    "navigation key {key} must route under unreleased summon mods {summon_mods:?}"
                );
            }

            let epoch = session.arm_summon_at(1_012, summon_mods);
            assert!(session.commit_visible_hwnd(epoch, 0xABCD));

            let post_release = session.evaluate_hook_tick(
                KeyInjectionKind::Hardware,
                HotkeyModifiers::NONE,
                0xABCD,
                |h| h == 0xABCD,
                || 1_040,
            );
            assert!(post_release.active);
            assert_eq!(post_release.residual_mods, HotkeyModifiers::NONE);

            let alt_tab_eval = session.evaluate_hook_tick(
                KeyInjectionKind::Hardware,
                ALT_ONLY,
                0xABCD,
                |h| h == 0xABCD,
                || 1_100,
            );
            assert_eq!(alt_tab_eval.residual_mods, HotkeyModifiers::NONE);
            let intentional_alt_tab = classify_passive_overlay_key_with_residual(
                "Tab",
                false,
                false,
                true,
                false,
                false,
                false,
                alt_tab_eval.residual_mods.alt,
                alt_tab_eval.residual_mods.meta,
            );
            assert_eq!(intentional_alt_tab, None);
        }
    }

    #[test]
    fn counterexample_issue63_remapper_physical_modifier_held_with_injected_arrows_never_leaks_to_edge()
     {
        let mut tracker_a = HookStreamModifierTracker::new();
        let mods_a =
            tracker_a.observe_key(0x28, true, KeyInjectionKind::ExternalInjected, ALT_ONLY);
        assert_eq!(
            mods_a,
            HotkeyModifiers::NONE,
            "physical layer key swallowed by upstream remapper must not pollute injected arrow keys"
        );

        let mut tracker_b = HookStreamModifierTracker::new();
        assert_eq!(
            tracker_b.observe_key(VK_LMENU_VK, true, KeyInjectionKind::Hardware, ALT_ONLY),
            ALT_ONLY
        );
        assert_eq!(
            tracker_b.observe_key(
                VK_LMENU_VK,
                false,
                KeyInjectionKind::ExternalInjected,
                ALT_ONLY,
            ),
            HotkeyModifiers::NONE
        );
        let mods_b =
            tracker_b.observe_key(0x28, true, KeyInjectionKind::ExternalInjected, ALT_ONLY);
        assert_eq!(
            mods_b,
            HotkeyModifiers::NONE,
            "remapper synthetic modifier release before injected arrow must yield clean NO_MODS"
        );

        let mut tracker_c = HookStreamModifierTracker::new();
        assert_eq!(
            tracker_c.observe_key(VK_LWIN_VK, true, KeyInjectionKind::Hardware, WIN_ONLY),
            WIN_ONLY
        );
        let recovered = tracker_c.observe_key(
            0x28,
            true,
            KeyInjectionKind::Hardware,
            HotkeyModifiers::NONE,
        );
        assert_eq!(
            recovered,
            HotkeyModifiers::NONE,
            "hardware stuck Win latch must self-clear once hardware confirms Win is released"
        );
    }

    #[test]
    fn counterexample_stale_commit_or_zero_hwnd_cannot_resurrect_disarmed_session() {
        let session = PassiveOverlaySession::new();
        let e1 = session.arm_summon_at(500, HotkeyModifiers::NONE);
        assert!(!session.commit_visible_hwnd(e1, 0));
        assert!(session.disarm());
        assert!(!session.commit_visible_hwnd(e1, 0x1111));
        assert_eq!(session.phase(), PassiveSessionPhase::Disarmed);

        let e2 = session.arm_summon_at(600, HotkeyModifiers::NONE);
        let e3 = session.arm_summon_at(610, HotkeyModifiers::NONE);
        assert!(!session.commit_visible_hwnd(e2, 0x2222));
        assert!(session.commit_visible_hwnd(e3, 0x3333));
        assert_eq!(
            session.phase(),
            PassiveSessionPhase::Active {
                epoch: e3,
                bound_hwnd: 0x3333,
                residual_mods: HotkeyModifiers::NONE,
            }
        );

        let post_hide = session.evaluate_hook_tick(
            KeyInjectionKind::Hardware,
            HotkeyModifiers::NONE,
            0x3333,
            |_| false,
            || 700,
        );
        assert!(!post_hide.active);
        assert!(post_hide.fail_open_disarmed);
        assert_eq!(session.phase(), PassiveSessionPhase::Disarmed);
    }

    proptest! {
        #[test]
        fn property_passive_session_residual_is_monotonically_non_increasing_and_fails_open(
            ops in prop::collection::vec((0u8..6, 0u8..16, any::<bool>(), 0u64..2_500), 1..64)
        ) {
            let session = PassiveOverlaySession::new();
            let mut now = 10_000u64;
            let mut last_epoch = 0u64;
            let mut disarmed = true;
            let mut prev_res_bits = 0u8;

            for (kind, mod_mask, vis, dt) in ops {
                now = now.saturating_add(dt);
                let mods = decode_hotkey_modifiers(mod_mask);
                match kind {
                    0 => {
                        last_epoch = session.arm_summon_at(now, mods);
                        disarmed = false;
                        prev_res_bits |= encode_hotkey_modifiers(mods);
                        let recent_ms = session.recent_summon_ms.load(Ordering::Acquire);
                        if recent_ms != 0 && now.saturating_sub(recent_ms) <= RECENT_SUMMON_MODIFIER_INHERIT_MS {
                            prev_res_bits |= session.recent_summon_mods.load(Ordering::Relaxed);
                        }
                    }
                    1 => {
                        let ok = session.commit_visible_hwnd(last_epoch, 0x7777);
                        if disarmed {
                            prop_assert!(!ok);
                        }
                    }
                    2 => {
                        let _ = session.disarm();
                        disarmed = true;
                        prev_res_bits = 0;
                    }
                    3 => {
                        session.on_summon_hotkey_in_hook(now, mods, !vis);
                        if disarmed && !vis {
                            disarmed = false;
                            prev_res_bits = encode_hotkey_modifiers(mods);
                        }
                    }
                    _ => {
                        let inj = if kind == 4 {
                            KeyInjectionKind::SelfSynthesized
                        } else {
                            KeyInjectionKind::Hardware
                        };
                        let eval = session.evaluate_hook_tick(
                            inj,
                            mods,
                            0x7777,
                            |_| vis,
                            || now,
                        );
                        if disarmed {
                            prop_assert!(!eval.active);
                            prop_assert!(!eval.fail_open_disarmed);
                        } else if !inj.is_self_synthesized() {
                            let new_bits = encode_hotkey_modifiers(eval.residual_mods);
                            prop_assert_eq!(new_bits & !prev_res_bits, 0);
                            prev_res_bits = new_bits;
                        }
                        if eval.fail_open_disarmed {
                            disarmed = true;
                            prev_res_bits = 0;
                            prop_assert_eq!(session.phase(), PassiveSessionPhase::Disarmed);
                        }
                    }
                }
            }
        }
    }
}
