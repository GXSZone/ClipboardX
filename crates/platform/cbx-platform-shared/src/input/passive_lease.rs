//! Lock-free generation-bound lease state machine for passive-overlay keyboard capture.
//!
//! Bridges asynchronous UI window creation/showing (`cx.open_window` / `ShowWindow(SW_SHOWNOACTIVATE)`)
//! with synchronous OS low-level keyboard hooks (`WH_KEYBOARD_LL`) so releasing the summon hotkey
//! chord while the native panel window is still transitioning to visible never disarms navigation
//! capture prematurely, while preserving strict fail-open hardware safety once visible or timed out.

use std::sync::atomic::{AtomicU64, Ordering};

/// Monotonic non-zero lease token identifying one passive-overlay summon generation (`0` = none).
pub type PassiveOverlayEpoch = u64;

/// Maximum duration (milliseconds) a newly armed summon lease may wait for native window visibility
/// before failing open automatically inside the low-level keyboard hook.
pub const PASSIVE_SUMMON_VISIBILITY_GRACE_MS: u64 = 1_500;

const EPOCH_BITS: u32 = 62;
const EPOCH_MASK: u64 = (1u64 << EPOCH_BITS) - 1;
const PHASE_DISARMED: u64 = 0;
const PHASE_SUMMON_PENDING: u64 = 1u64 << EPOCH_BITS;
const PHASE_VISIBLE_COMMITTED: u64 = 2u64 << EPOCH_BITS;

/// Observable lifecycle state of a [`PassiveOverlayLease`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassiveOverlayLeasePhase {
    Disarmed,
    SummonPending {
        epoch: PassiveOverlayEpoch,
        armed_at_ms: u64,
    },
    VisibleCommitted {
        epoch: PassiveOverlayEpoch,
    },
}

/// Outcome of evaluating [`PassiveOverlayLease::evaluate_hook_tick`] inside a low-level key hook.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PassiveHookLeaseEval {
    /// Whether passive-overlay navigation keys should be intercepted and routed to the panel.
    pub active: bool,
    /// `true` when the hook just transitioned the lease to `Disarmed` due to a fail-open condition
    /// (native window hidden after commit, or summon visibility grace expired).
    pub fail_open_disarmed: bool,
}

impl PassiveHookLeaseEval {
    pub const INACTIVE: Self = Self {
        active: false,
        fail_open_disarmed: false,
    };
    pub const ACTIVE: Self = Self {
        active: true,
        fail_open_disarmed: false,
    };
    pub const FAIL_OPEN_DISARMED: Self = Self {
        active: false,
        fail_open_disarmed: true,
    };
}

/// Lock-free, zero-allocation atomic lease coordinating passive-overlay keyboard capture across
/// UI shell transitions and real-time OS keyboard hook callbacks.
#[derive(Debug)]
pub struct PassiveOverlayLease {
    packed: AtomicU64,
    armed_at_ms: AtomicU64,
    next_epoch: AtomicU64,
}

impl Default for PassiveOverlayLease {
    fn default() -> Self {
        Self::new()
    }
}

impl PassiveOverlayLease {
    pub const fn new() -> Self {
        Self {
            packed: AtomicU64::new(PHASE_DISARMED),
            armed_at_ms: AtomicU64::new(0),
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

    /// Snapshot of the current lease phase for diagnostics and deterministic unit testing.
    pub fn phase(&self) -> PassiveOverlayLeasePhase {
        let cur = self.packed.load(Ordering::Acquire);
        let phase = cur & !EPOCH_MASK;
        let epoch = cur & EPOCH_MASK;
        if epoch == 0 || phase == PHASE_DISARMED {
            return PassiveOverlayLeasePhase::Disarmed;
        }
        match phase {
            PHASE_SUMMON_PENDING => PassiveOverlayLeasePhase::SummonPending {
                epoch,
                armed_at_ms: self.armed_at_ms.load(Ordering::Relaxed),
            },
            PHASE_VISIBLE_COMMITTED => PassiveOverlayLeasePhase::VisibleCommitted { epoch },
            _ => PassiveOverlayLeasePhase::Disarmed,
        }
    }

    /// Arms a new `SummonPending` generation stamped at `now_ms`, returning its unique epoch.
    pub fn arm_summon_at(&self, now_ms: u64) -> PassiveOverlayEpoch {
        let epoch = self.mint_epoch();
        self.armed_at_ms.store(now_ms, Ordering::Relaxed);
        self.packed
            .store(PHASE_SUMMON_PENDING | epoch, Ordering::Release);
        epoch
    }

    /// Promotes `epoch` from `SummonPending` to `VisibleCommitted` once the native window is shown.
    ///
    /// Stale epochs (from superseded summons or after [`Self::disarm`]) are rejected atomically.
    pub fn commit_visible(&self, epoch: PassiveOverlayEpoch) -> bool {
        let masked = epoch & EPOCH_MASK;
        if masked == 0 {
            return false;
        }
        let pending = PHASE_SUMMON_PENDING | masked;
        let committed = PHASE_VISIBLE_COMMITTED | masked;
        match self
            .packed
            .compare_exchange(pending, committed, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => true,
            Err(actual) => actual == committed,
        }
    }

    /// Unconditionally disarms passive-overlay capture, returning `true` if a lease was active.
    pub fn disarm(&self) -> bool {
        self.packed.swap(PHASE_DISARMED, Ordering::AcqRel) != PHASE_DISARMED
    }

    /// Evaluates whether passive-overlay keyboard routing is active inside an OS keyboard hook.
    ///
    /// Fast-paths in a single `Acquire` load when disarmed so normal background typing incurs zero
    /// Win32 window-visibility or timer syscalls.
    pub fn evaluate_hook_tick<V, T>(
        &self,
        is_injected_self: bool,
        is_hwnd_visible: V,
        now_ms: T,
    ) -> PassiveHookLeaseEval
    where
        V: FnOnce() -> bool,
        T: FnOnce() -> u64,
    {
        let cur = self.packed.load(Ordering::Acquire);
        let phase = cur & !EPOCH_MASK;
        let epoch = cur & EPOCH_MASK;
        if phase == PHASE_DISARMED || epoch == 0 {
            return PassiveHookLeaseEval::INACTIVE;
        }

        // Self-injected Start-menu suppression mask keys (`VK_WIN_MASK`) must never mutate or
        // disarm the active summon lease; downstream `HookDecisionEngine` passes them untouched.
        if is_injected_self {
            return PassiveHookLeaseEval::ACTIVE;
        }

        let visible = is_hwnd_visible();
        match phase {
            PHASE_SUMMON_PENDING => {
                if visible {
                    let _ = self.packed.compare_exchange(
                        cur,
                        PHASE_VISIBLE_COMMITTED | epoch,
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                    );
                    return PassiveHookLeaseEval::ACTIVE;
                }
                let armed_ms = self.armed_at_ms.load(Ordering::Relaxed);
                let elapsed = now_ms().saturating_sub(armed_ms);
                if elapsed < PASSIVE_SUMMON_VISIBILITY_GRACE_MS {
                    PassiveHookLeaseEval::ACTIVE
                } else {
                    let disarmed = self
                        .packed
                        .compare_exchange(cur, PHASE_DISARMED, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok();
                    if disarmed {
                        PassiveHookLeaseEval::FAIL_OPEN_DISARMED
                    } else {
                        PassiveHookLeaseEval::INACTIVE
                    }
                }
            }
            PHASE_VISIBLE_COMMITTED => {
                if visible {
                    PassiveHookLeaseEval::ACTIVE
                } else {
                    let disarmed = self
                        .packed
                        .compare_exchange(cur, PHASE_DISARMED, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok();
                    if disarmed {
                        PassiveHookLeaseEval::FAIL_OPEN_DISARMED
                    } else {
                        PassiveHookLeaseEval::INACTIVE
                    }
                }
            }
            _ => PassiveHookLeaseEval::INACTIVE,
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn counterexample_issue_63_summon_keyup_before_async_show_preserves_passive_navigation() {
        let lease = PassiveOverlayLease::new();
        assert_eq!(lease.phase(), PassiveOverlayLeasePhase::Disarmed);

        // 1. User presses Alt+/ or Win+V in Edge (`AutoHide` resident panel currently hidden).
        let epoch = lease.arm_summon_at(1_000);
        assert_ne!(epoch, 0);

        // 2. Synthetic VK_WIN_MASK (0xE8) and physical V/Win/Alt/Slash KeyUp arrive 3ms later
        //    BEFORE `schedule_main_window_placement` runs `ShowWindow(SW_SHOWNOACTIVATE)`.
        let mask_eval = lease.evaluate_hook_tick(true, || false, || 1_002);
        assert!(mask_eval.active);
        assert!(!mask_eval.fail_open_disarmed);

        let keyup_eval = lease.evaluate_hook_tick(false, || false, || 1_004);
        assert!(
            keyup_eval.active,
            "releasing summon keys while async ShowWindow is in flight must NOT disarm passive capture"
        );
        assert!(!keyup_eval.fail_open_disarmed);

        // 3. `schedule_main_window_placement` finishes `ShowWindow(SW_SHOWNOACTIVATE)` at 1_010ms
        //    and commits visibility for `epoch`.
        assert!(lease.commit_visible(epoch));
        assert_eq!(
            lease.phase(),
            PassiveOverlayLeasePhase::VisibleCommitted { epoch }
        );

        // 4. Subsequent Up / Down / Tab navigation while visible routes to ClipboardX, not Edge.
        let nav_eval = lease.evaluate_hook_tick(false, || true, || 1_050);
        assert!(nav_eval.active);
        assert!(!nav_eval.fail_open_disarmed);

        // 5. Once the native HWND actually hides after commit, the next physical key fails open immediately.
        let post_hide_eval = lease.evaluate_hook_tick(false, || false, || 1_200);
        assert!(!post_hide_eval.active);
        assert!(post_hide_eval.fail_open_disarmed);
        assert_eq!(lease.phase(), PassiveOverlayLeasePhase::Disarmed);
    }

    #[test]
    fn counterexample_stale_commit_cannot_resurrect_disarmed_or_superseded_summon() {
        let lease = PassiveOverlayLease::new();
        let e1 = lease.arm_summon_at(500);
        assert!(lease.disarm());
        assert!(
            !lease.commit_visible(e1),
            "late async show task must never re-arm an explicitly disarmed panel"
        );
        assert_eq!(lease.phase(), PassiveOverlayLeasePhase::Disarmed);

        let e2 = lease.arm_summon_at(600);
        let e3 = lease.arm_summon_at(610);
        assert!(!lease.commit_visible(e2));
        assert!(lease.commit_visible(e3));
        assert_eq!(
            lease.phase(),
            PassiveOverlayLeasePhase::VisibleCommitted { epoch: e3 }
        );
    }

    #[test]
    fn counterexample_unshown_summon_fails_open_after_visibility_grace_window() {
        let lease = PassiveOverlayLease::new();
        let _epoch = lease.arm_summon_at(2_000);

        // Within grace window: stays armed.
        let within = lease.evaluate_hook_tick(
            false,
            || false,
            || 2_000 + PASSIVE_SUMMON_VISIBILITY_GRACE_MS - 1,
        );
        assert!(within.active);

        // At grace ceiling with window still hidden: fails open so user keyboard never locks up.
        let expired = lease.evaluate_hook_tick(
            false,
            || false,
            || 2_000 + PASSIVE_SUMMON_VISIBILITY_GRACE_MS,
        );
        assert!(!expired.active);
        assert!(expired.fail_open_disarmed);
        assert_eq!(lease.phase(), PassiveOverlayLeasePhase::Disarmed);
    }

    proptest! {
        #[test]
        fn property_passive_lease_never_resurrects_after_disarm_and_always_fails_open(
            ops in prop::collection::vec((0u8..5, any::<bool>(), any::<bool>(), 0u64..3_000), 1..64)
        ) {
            let lease = PassiveOverlayLease::new();
            let mut now = 10_000u64;
            let mut last_epoch = 0u64;
            let mut explicitly_disarmed = true;

            for (kind, vis, self_inj, dt) in ops {
                now = now.saturating_add(dt);
                match kind {
                    0 => {
                        last_epoch = lease.arm_summon_at(now);
                        explicitly_disarmed = false;
                    }
                    1 => {
                        let ok = lease.commit_visible(last_epoch);
                        if explicitly_disarmed {
                            prop_assert!(!ok);
                        }
                    }
                    2 => {
                        let _ = lease.disarm();
                        explicitly_disarmed = true;
                    }
                    3 => {
                        if last_epoch > 1 {
                            prop_assert!(!lease.commit_visible(last_epoch - 1));
                        }
                    }
                    _ => {
                        let eval = lease.evaluate_hook_tick(self_inj, || vis, || now);
                        if explicitly_disarmed {
                            prop_assert!(!eval.active);
                            prop_assert!(!eval.fail_open_disarmed);
                        }
                        if eval.fail_open_disarmed {
                            explicitly_disarmed = true;
                            prop_assert_eq!(lease.phase(), PassiveOverlayLeasePhase::Disarmed);
                        }
                    }
                }
            }
        }
    }
}
