//! One-shot timers for the shell's housekeeping: standby memory reclamation, tray icon
//! registration retries, the post-launch storage trim, and respawning failed background workers.
//! Each timer exists only while its condition holds and is re-derived from shell state after
//! every event the shell handles.

use std::rc::Rc;
use std::time::{Duration, Instant};

use cbx_shell_fsm::{
    IDLE_DEEP_RECLAIM_SECS, IDLE_LIGHT_RECLAIM_SECS, IdleReclaimTier,
    STANDBY_BACKGROUND_TRIM_COOLDOWN_SECS,
};
use gpui_kit::{App, Task};

use crate::{ShellAction, ShellController};

/// Interval between respawn attempts for a background worker whose thread failed to start.
const SUPERVISOR_RETRY_INTERVAL: Duration = Duration::from_secs(2);

/// Housekeeping deadline kinds; each owns at most one pending timer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellDeadline {
    IdleReclaim,
    TrayRetry,
    StartupTrim,
    SupervisorRetry,
    MouseHold,
}

impl ShellDeadline {
    const ALL: [Self; 5] = [
        Self::IdleReclaim,
        Self::TrayRetry,
        Self::StartupTrim,
        Self::SupervisorRetry,
        Self::MouseHold,
    ];

    const fn slot(self) -> usize {
        match self {
            Self::IdleReclaim => 0,
            Self::TrayRetry => 1,
            Self::StartupTrim => 2,
            Self::SupervisorRetry => 3,
            Self::MouseHold => 4,
        }
    }
}

/// Pending housekeeping timers and the instant each was armed for.
#[derive(Default)]
pub(crate) struct DeadlineTimers {
    slots: [Option<(Instant, Task<()>)>; 5],
}

impl DeadlineTimers {
    fn armed_for(&self, kind: ShellDeadline) -> Option<Instant> {
        self.slots[kind.slot()].as_ref().map(|(at, _)| *at)
    }

    pub(crate) fn clear_all(&mut self) {
        self.slots = Default::default();
    }
}

/// When the next idle reclamation step is due, given the quiet-standby start and current tier.
pub(crate) fn idle_reclaim_due(
    quiet_since: Option<Instant>,
    tier: IdleReclaimTier,
    background_dirty_since: Option<Instant>,
) -> Option<Instant> {
    let since = quiet_since?;
    match tier {
        IdleReclaimTier::Active => Some(since + Duration::from_secs(IDLE_LIGHT_RECLAIM_SECS)),
        IdleReclaimTier::LightReclaimed => {
            Some(since + Duration::from_secs(IDLE_DEEP_RECLAIM_SECS))
        }
        IdleReclaimTier::DeepReclaimed => background_dirty_since
            .map(|dirty| dirty + Duration::from_secs(STANDBY_BACKGROUND_TRIM_COOLDOWN_SECS)),
    }
}

impl ShellController {
    /// Brings every housekeeping timer and desktop pointer watch in line with current shell state.
    pub(crate) fn sync_deadlines(&mut self, cx: &mut App) {
        let now = Instant::now();
        let cfg = self.runtime.config().snapshot_config();
        let show_tray = cfg.portable.show_tray_icon;
        if !cfg.portable.mouse_trigger_button.is_enabled() {
            self.mouse_hold_fsm.reset();
        }
        self.sync_pointer_watch();
        self.sync_tray_visibility_and_retry(show_tray, now, cx);
        self.advance_idle_reclaim_state(now, cx);
        for kind in ShellDeadline::ALL {
            let due = self.deadline_due(kind, now);
            if due == self.deadlines.armed_for(kind) {
                continue;
            }
            self.deadlines.slots[kind.slot()] =
                due.map(|at| (at, self.spawn_deadline(kind, at, cx)));
        }
    }

    fn deadline_due(&self, kind: ShellDeadline, now: Instant) -> Option<Instant> {
        match kind {
            ShellDeadline::IdleReclaim => idle_reclaim_due(
                self.quiet_idle_since,
                self.idle_reclaim_tier,
                self.standby_background_dirty_since,
            ),
            ShellDeadline::TrayRetry => self.tray_retry.next_attempt_at(),
            ShellDeadline::StartupTrim => self.startup_trim_at,
            ShellDeadline::SupervisorRetry => {
                self.runtime.has_degraded_background_supervisors().then(|| {
                    self.deadlines
                        .armed_for(kind)
                        .unwrap_or(now + SUPERVISOR_RETRY_INTERVAL)
                })
            }
            ShellDeadline::MouseHold => self.mouse_hold_fsm.pending_deadline(),
        }
    }

    fn spawn_deadline(&self, kind: ShellDeadline, at: Instant, cx: &mut App) -> Task<()> {
        let delay = at.saturating_duration_since(Instant::now());
        let tx = self.action_tx.clone();
        let wake = Rc::clone(&self.wake_drain);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(delay).await;
            if tx.send(ShellAction::Deadline(kind, at)).is_ok() {
                wake();
            }
        })
    }

    /// A housekeeping timer fired; stale messages from cancelled or rescheduled timers are
    /// ignored so backoff intervals and idle tiers never jump ahead.
    pub(crate) fn on_deadline(&mut self, kind: ShellDeadline, armed_for: Instant, cx: &mut App) {
        if self.deadlines.armed_for(kind) != Some(armed_for) {
            return;
        }
        self.deadlines.slots[kind.slot()] = None;
        let now = armed_for.max(Instant::now());
        match kind {
            ShellDeadline::IdleReclaim => self.advance_idle_reclaim_state(now, cx),
            ShellDeadline::TrayRetry => {
                let show = self
                    .runtime
                    .config()
                    .snapshot_config()
                    .portable
                    .show_tray_icon;
                self.sync_tray_visibility_and_retry(show, now, cx);
            }
            ShellDeadline::StartupTrim => {
                if self.startup_trim_at.is_some_and(|due| now >= due) {
                    self.startup_trim_at = None;
                    self.runtime.data().reclaim_storage_memory();
                }
            }
            ShellDeadline::SupervisorRetry => {
                self.runtime.poll_background_supervisors();
            }
            ShellDeadline::MouseHold => {
                self.on_mouse_hold_deadline(now, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_reclaim_steps_follow_the_tier() {
        let since = Instant::now();
        assert_eq!(idle_reclaim_due(None, IdleReclaimTier::Active, None), None);
        assert_eq!(
            idle_reclaim_due(Some(since), IdleReclaimTier::Active, None),
            Some(since + Duration::from_secs(IDLE_LIGHT_RECLAIM_SECS))
        );
        assert_eq!(
            idle_reclaim_due(Some(since), IdleReclaimTier::LightReclaimed, None),
            Some(since + Duration::from_secs(IDLE_DEEP_RECLAIM_SECS))
        );
        assert_eq!(
            idle_reclaim_due(Some(since), IdleReclaimTier::DeepReclaimed, None),
            None,
            "deep standby only wakes again for background captures"
        );
        let dirty = since + Duration::from_secs(70);
        assert_eq!(
            idle_reclaim_due(Some(since), IdleReclaimTier::DeepReclaimed, Some(dirty)),
            Some(dirty + Duration::from_secs(STANDBY_BACKGROUND_TRIM_COOLDOWN_SECS))
        );
    }
}
