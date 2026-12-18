//! Pure low-power background scheduler for automatic E2EE WebDAV synchronization,
//! shared identically across single-process desktop runtimes and zero-GPU resident daemons.

use std::time::{Duration, Instant};

use crate::settings::{AppConfig, WebDavSyncCadence};

/// Trigger source tracked by [`AutoWebDavSyncScheduler`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSyncTriggerKind {
    Periodic,
    Mutation,
    PanelSummon,
}

impl AutoSyncTriggerKind {
    pub const fn cli_token(self) -> &'static str {
        match self {
            Self::Periodic => "periodic",
            Self::Mutation => "mutation",
            Self::PanelSummon => "summon",
        }
    }
}

/// Direction plan emitted by [`AutoWebDavSyncScheduler::mark_started_plan`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoSyncDirectionToken {
    PushOnly,
    PullOnly,
    Bidirectional,
}

impl AutoSyncDirectionToken {
    pub const fn cli_token(self) -> &'static str {
        match self {
            Self::PushOnly => "push",
            Self::PullOnly => "pull",
            Self::Bidirectional => "both",
        }
    }
}

/// Pure low-power scheduler for background automatic E2EE WebDAV synchronization.
#[derive(Debug, Clone, Copy)]
pub struct AutoWebDavSyncScheduler {
    next_due_at: Option<Instant>,
    last_finished_at: Option<Instant>,
    in_flight: bool,
    pending_local_mutation: bool,
    pending_trigger: AutoSyncTriggerKind,
}

impl AutoWebDavSyncScheduler {
    pub fn new(now: Instant, cadence: WebDavSyncCadence) -> Self {
        Self {
            next_due_at: cadence
                .initial_delay_secs()
                .map(|secs| now + Duration::from_secs(secs)),
            last_finished_at: None,
            in_flight: false,
            pending_local_mutation: false,
            pending_trigger: AutoSyncTriggerKind::Periodic,
        }
    }

    /// Accelerates the next automatic sync cycle after a local history mutation while preserving
    /// the configured cadence debounce window to prevent rapid WebDAV chatter.
    /// In [`WebDavSyncCadence::OnDemand`] mode, records the local mutation without arming a timer.
    pub fn note_local_mutation(&mut self, now: Instant, cadence: WebDavSyncCadence) {
        self.pending_local_mutation = true;
        if self.in_flight {
            return;
        }
        let Some(debounce_secs) = cadence.mutation_debounce_secs() else {
            return;
        };
        let earliest = now + Duration::from_secs(debounce_secs);
        if self.next_due_at.is_none_or(|due| earliest < due) {
            self.next_due_at = Some(earliest);
            self.pending_trigger = AutoSyncTriggerKind::Mutation;
        }
    }

    /// Arms an expedited initial check when the user enables automatic WebDAV sync at runtime
    /// (skipped in [`WebDavSyncCadence::OnDemand`] mode so zero background timer fires).
    pub fn arm_soon(&mut self, now: Instant, cadence: WebDavSyncCadence) {
        if self.in_flight || cadence.periodic_interval_secs().is_none() {
            return;
        }
        let soon = now + Duration::from_secs(5);
        if self.next_due_at.is_none_or(|due| soon < due) {
            self.next_due_at = Some(soon);
            self.pending_trigger = AutoSyncTriggerKind::Periodic;
        }
    }

    /// Re-evaluates the scheduled deadline whenever the user switches [`WebDavSyncCadence`].
    pub fn on_cadence_changed(&mut self, now: Instant, cadence: WebDavSyncCadence) {
        if self.in_flight {
            return;
        }
        let next_cap = if self.pending_local_mutation {
            cadence.mutation_debounce_secs()
        } else {
            cadence.periodic_interval_secs()
        };
        match next_cap {
            None => {
                // OnDemand disables background timers unless a summon pull is already queued.
                if self.pending_trigger != AutoSyncTriggerKind::PanelSummon {
                    self.next_due_at = None;
                }
            }
            Some(secs) => {
                let capped_due = now + Duration::from_secs(secs);
                if self.next_due_at.is_none_or(|due| capped_due < due) {
                    self.next_due_at = Some(capped_due);
                    self.pending_trigger = if self.pending_local_mutation {
                        AutoSyncTriggerKind::Mutation
                    } else {
                        AutoSyncTriggerKind::Periodic
                    };
                }
            }
        }
    }

    /// Requests an asynchronous lightweight background pull when the user summons the main panel,
    /// honoring `pull_on_summon` and the per-cadence cooldown window to prevent provider throttling.
    pub fn request_summon_pull(
        &mut self,
        now: Instant,
        enabled: bool,
        endpoint_configured: bool,
        pull_on_summon: bool,
        cadence: WebDavSyncCadence,
    ) -> bool {
        if !enabled || !endpoint_configured || !pull_on_summon || self.in_flight {
            return false;
        }
        let cooldown = Duration::from_secs(cadence.summon_pull_cooldown_secs());
        if let Some(last) = self.last_finished_at
            && now.saturating_duration_since(last) < cooldown
        {
            return false;
        }
        self.next_due_at = Some(now);
        self.pending_trigger = AutoSyncTriggerKind::PanelSummon;
        true
    }

    /// Convenience wrapper deriving enablement and cadence flags directly from [`AppConfig`].
    pub fn request_summon_pull_for_cfg(&mut self, now: Instant, cfg: &AppConfig) -> bool {
        self.request_summon_pull(
            now,
            cfg.local.webdav_sync_enabled,
            !cfg.local.webdav_endpoint_url.trim().is_empty(),
            cfg.local.webdav_pull_on_summon,
            cfg.local.webdav_sync_cadence,
        )
    }

    pub fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    pub fn should_trigger(&self, now: Instant, enabled: bool, endpoint_configured: bool) -> bool {
        enabled
            && endpoint_configured
            && !self.in_flight
            && self.next_due_at.is_some_and(|due| now >= due)
    }

    pub fn next_due_in(
        &self,
        now: Instant,
        enabled: bool,
        endpoint_configured: bool,
    ) -> Option<Duration> {
        if !enabled || !endpoint_configured || self.in_flight {
            return None;
        }
        self.next_due_at
            .map(|due| due.saturating_duration_since(now))
    }

    /// Marks the pending sync cycle as in-flight and returns both the trigger origin and the
    /// decoupled sync direction (`PushOnly` for write-debounced uploads, `PullOnly` for periodic/
    /// summon checks when no local mutation is pending, or `Bidirectional` when both are due).
    pub fn mark_started_plan(&mut self) -> (AutoSyncTriggerKind, AutoSyncDirectionToken) {
        self.in_flight = true;
        let had_mutation = self.pending_local_mutation;
        self.pending_local_mutation = false;
        let trigger = self.pending_trigger;
        self.pending_trigger = AutoSyncTriggerKind::Periodic;
        let direction = match trigger {
            AutoSyncTriggerKind::Mutation => AutoSyncDirectionToken::PushOnly,
            AutoSyncTriggerKind::Periodic | AutoSyncTriggerKind::PanelSummon => {
                if had_mutation {
                    AutoSyncDirectionToken::Bidirectional
                } else {
                    AutoSyncDirectionToken::PullOnly
                }
            }
        };
        (trigger, direction)
    }

    /// Records completion of a background or manual sync cycle, respecting explicit HTTP `429/503`
    /// `Retry-After` backoff durations when present.
    pub fn mark_finished_with_backoff(
        &mut self,
        now: Instant,
        succeeded: bool,
        rate_limit_secs: Option<u64>,
        cadence: WebDavSyncCadence,
    ) {
        let was_in_flight = self.in_flight;
        self.in_flight = false;
        self.last_finished_at = Some(now);
        if !was_in_flight && succeeded {
            self.pending_local_mutation = false;
        }
        if let Some(secs) = rate_limit_secs {
            let backoff = Duration::from_secs(secs.max(1));
            self.pending_trigger = AutoSyncTriggerKind::Periodic;
            self.next_due_at =
                if cadence.periodic_interval_secs().is_some() || self.pending_local_mutation {
                    Some(now + backoff)
                } else {
                    None
                };
            return;
        }
        if !succeeded {
            self.pending_trigger = AutoSyncTriggerKind::Periodic;
            self.next_due_at = cadence
                .periodic_interval_secs()
                .map(|_| now + Duration::from_secs(cadence.retry_delay_secs()));
            return;
        }
        if self.pending_local_mutation {
            self.pending_trigger = AutoSyncTriggerKind::Mutation;
            self.next_due_at = cadence
                .mutation_debounce_secs()
                .map(|secs| now + Duration::from_secs(secs));
        } else {
            self.pending_trigger = AutoSyncTriggerKind::Periodic;
            self.next_due_at = cadence
                .periodic_interval_secs()
                .map(|secs| now + Duration::from_secs(secs));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexample_auto_webdav_sync_scheduler_gates_on_enabled_endpoint_and_debounces_writes() {
        let t0 = Instant::now();
        let power_saver = WebDavSyncCadence::PowerSaver;
        let mut sched = AutoWebDavSyncScheduler::new(t0, power_saver);

        assert!(!sched.should_trigger(t0 + Duration::from_secs(600), false, true));
        assert!(!sched.should_trigger(t0 + Duration::from_secs(600), true, false));
        assert_eq!(sched.next_due_in(t0, false, true), None);
        assert_eq!(sched.next_due_in(t0, true, false), None);

        let initial_delay = Duration::from_secs(power_saver.initial_delay_secs().unwrap_or(0));
        let periodic_interval =
            Duration::from_secs(power_saver.periodic_interval_secs().unwrap_or(0));
        let mutation_debounce =
            Duration::from_secs(power_saver.mutation_debounce_secs().unwrap_or(0));
        let retry_delay = Duration::from_secs(power_saver.retry_delay_secs());

        assert!(!sched.should_trigger(t0 + Duration::from_secs(14), true, true));
        assert!(sched.should_trigger(t0 + initial_delay, true, true));

        let t1 = t0 + initial_delay;
        assert_eq!(
            sched.mark_started_plan(),
            (
                AutoSyncTriggerKind::Periodic,
                AutoSyncDirectionToken::PullOnly
            )
        );
        assert!(!sched.should_trigger(t1 + Duration::from_secs(600), true, true));
        sched.mark_finished_with_backoff(t1, true, None, power_saver);
        assert!(!sched.should_trigger(t1 + Duration::from_secs(599), true, true));
        assert!(sched.should_trigger(t1 + periodic_interval, true, true));

        let t_mut = t1 + Duration::from_secs(10);
        sched.note_local_mutation(t_mut, power_saver);
        assert!(!sched.should_trigger(t_mut + Duration::from_secs(4), true, true));
        assert!(sched.should_trigger(t_mut + mutation_debounce, true, true));

        let t_fail = t_mut + mutation_debounce;
        assert_eq!(
            sched.mark_started_plan(),
            (
                AutoSyncTriggerKind::Mutation,
                AutoSyncDirectionToken::PushOnly
            )
        );
        sched.mark_finished_with_backoff(t_fail, false, None, power_saver);
        assert!(!sched.should_trigger(t_fail + Duration::from_secs(179), true, true));
        assert!(sched.should_trigger(t_fail + retry_delay, true, true));

        let t_rl = t_fail + retry_delay;
        let _ = sched.mark_started_plan();
        sched.mark_finished_with_backoff(t_rl, false, Some(95), power_saver);
        assert!(!sched.should_trigger(t_rl + Duration::from_secs(94), true, true));
        assert!(sched.should_trigger(t_rl + Duration::from_secs(95), true, true));

        let t_enable = t_rl + Duration::from_secs(1);
        sched.arm_soon(t_enable, power_saver);
        assert!(!sched.should_trigger(t_enable + Duration::from_secs(4), true, true));
        assert!(sched.should_trigger(t_enable + Duration::from_secs(5), true, true));
    }

    #[test]
    fn counterexample_on_demand_cadence_has_zero_background_wakeups_and_legacy_balanced_alias() {
        let t0 = Instant::now();
        let on_demand = WebDavSyncCadence::OnDemand;
        let mut sched = AutoWebDavSyncScheduler::new(t0, on_demand);

        assert_eq!(sched.next_due_in(t0, true, true), None);
        sched.note_local_mutation(t0 + Duration::from_secs(10), on_demand);
        assert_eq!(
            sched.next_due_in(t0 + Duration::from_secs(3600), true, true),
            None
        );
        assert!(!sched.should_trigger(t0 + Duration::from_secs(3600), true, true));

        let t_summon = t0 + Duration::from_secs(20);
        assert!(sched.request_summon_pull(t_summon, true, true, true, on_demand));
        assert!(sched.should_trigger(t_summon, true, true));
        assert_eq!(
            sched.mark_started_plan(),
            (
                AutoSyncTriggerKind::PanelSummon,
                AutoSyncDirectionToken::Bidirectional
            )
        );
        sched.mark_finished_with_backoff(t_summon, true, None, on_demand);
        assert_eq!(sched.next_due_in(t_summon, true, true), None);
    }

    #[test]
    fn counterexample_realtime_cadence_and_panel_summon_pull_respect_cooldowns() {
        let t0 = Instant::now();
        let realtime = WebDavSyncCadence::Realtime;
        let mut sched = AutoWebDavSyncScheduler::new(t0, WebDavSyncCadence::PowerSaver);

        sched.on_cadence_changed(t0, realtime);
        assert!(sched.should_trigger(t0 + Duration::from_secs(30), true, true));

        let t1 = t0 + Duration::from_secs(30);
        let _ = sched.mark_started_plan();
        sched.mark_finished_with_backoff(t1, true, None, realtime);
        assert!(!sched.request_summon_pull(
            t1 + Duration::from_secs(2),
            true,
            true,
            true,
            realtime
        ));
        assert!(!sched.request_summon_pull(
            t1 + Duration::from_secs(5),
            true,
            true,
            false,
            realtime
        ));
        let t2 = t1 + Duration::from_secs(3);
        assert!(sched.request_summon_pull(t2, true, true, true, realtime));
        assert!(sched.should_trigger(t2, true, true));
        assert_eq!(
            sched.mark_started_plan().0,
            AutoSyncTriggerKind::PanelSummon
        );

        sched.mark_finished_with_backoff(t2, true, None, realtime);
        let t3 = t2 + Duration::from_secs(1);
        sched.note_local_mutation(t3, realtime);
        assert!(!sched.should_trigger(t3 + Duration::from_secs(1), true, true));
        assert!(sched.should_trigger(t3 + Duration::from_secs(2), true, true));

        let t_man = t3 + Duration::from_secs(5);
        sched.mark_finished_with_backoff(t_man, true, None, realtime);
        assert!(!sched.request_summon_pull(
            t_man + Duration::from_secs(1),
            true,
            true,
            true,
            realtime
        ));
    }

    #[test]
    fn property_webdav_cadence_presets_are_strictly_ordered_from_on_demand_to_realtime() {
        let o = WebDavSyncCadence::OnDemand;
        let p = WebDavSyncCadence::PowerSaver;
        let r = WebDavSyncCadence::Realtime;
        assert_eq!(o.mutation_debounce_secs(), None);
        assert_eq!(o.periodic_interval_secs(), None);
        assert!(p.mutation_debounce_secs() > r.mutation_debounce_secs());
        assert!(p.periodic_interval_secs() > r.periodic_interval_secs());
        assert!(p.retry_delay_secs() > r.retry_delay_secs());
        assert!(p.summon_pull_cooldown_secs() >= r.summon_pull_cooldown_secs());
    }
}
