//! Pure scheduling, idle-wait, and zeroizing vault DEK cache state machines owned by the
//! zero-GPU resident thin daemon.

use std::time::{Duration, Instant};

use cbx_model::{AppConfig, VaultUnlockPolicy, WebDavSyncCadence};
use zeroize::Zeroizing;

pub(crate) const DAEMON_LOOP_POLL_INTERVAL: Duration = Duration::from_millis(60);
pub(crate) const DAEMON_MIN_IDLE_WAIT: Duration = Duration::from_millis(50);
pub(crate) const STARTUP_RETENTION_DELAY: Duration = Duration::from_secs(3);
pub(crate) const RETENTION_WRITE_BATCH_THRESHOLD: usize = 32;
pub(crate) const RETENTION_WRITE_MIN_INTERVAL: Duration = Duration::from_secs(2);
pub(crate) const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(60);
pub(crate) const DAEMON_UPDATE_INITIAL_DELAY: Duration = Duration::from_secs(30);
pub(crate) const DAEMON_UPDATE_PERIODIC_INTERVAL: Duration = Duration::from_secs(12 * 60 * 60);
pub(crate) const DAEMON_UPDATE_RETRY_DELAY: Duration = Duration::from_secs(10 * 60);
/// Maximum time a retiring ephemeral UI worker may linger after standby handoff before forced kill.
pub(crate) const WORKER_RETIRE_KILL_GRACE: Duration = Duration::from_secs(5);

/// Returns `true` only when no native event-driven single-instance wakeup socket is active and
/// the daemon must fall back to polling `data_dir/wakeup.signal`.
pub(crate) const fn should_poll_wakeup_signal_file(has_native_wakeup_listener: bool) -> bool {
    !has_native_wakeup_listener
}

/// Returns `true` when an unready UI worker launched with GPU affinity overrides should retry
/// once without those environment overrides.
pub(crate) const fn should_retry_without_gpu_affinity(
    worker_ready: bool,
    used_gpu_affinity_overrides: bool,
    gpu_affinity_disabled: bool,
) -> bool {
    !worker_ready && used_gpu_affinity_overrides && !gpu_affinity_disabled
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RetentionPruneReason {
    StartupSweep,
    WriteBurst,
    PeriodicMaintenance,
}

/// Pure retention maintenance scheduler ensuring `max_items` / `max_days` pruning runs shortly
/// after startup, during burst writes without waiting a full 60s window, and on periodic cadence.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RetentionPruneTracker {
    started_at: Instant,
    last_prune: Instant,
    last_periodic_maintenance: Instant,
    startup_prune_done: bool,
    writes_since_prune: usize,
}

impl RetentionPruneTracker {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            started_at: now,
            last_prune: now,
            last_periodic_maintenance: now,
            startup_prune_done: false,
            writes_since_prune: 0,
        }
    }

    pub(crate) fn record_writes(&mut self, delta: usize) {
        self.writes_since_prune = self.writes_since_prune.saturating_add(delta);
    }

    pub(crate) fn force_startup_or_config_sweep(&mut self) {
        self.startup_prune_done = false;
        self.started_at = Instant::now()
            .checked_sub(STARTUP_RETENTION_DELAY)
            .unwrap_or_else(Instant::now);
    }

    pub(crate) fn due_reason(
        &self,
        now: Instant,
        max_items_enabled: bool,
    ) -> Option<RetentionPruneReason> {
        if now.saturating_duration_since(self.last_periodic_maintenance) >= MAINTENANCE_INTERVAL {
            return Some(RetentionPruneReason::PeriodicMaintenance);
        }
        if !self.startup_prune_done
            && now.saturating_duration_since(self.started_at) >= STARTUP_RETENTION_DELAY
        {
            return Some(RetentionPruneReason::StartupSweep);
        }
        if max_items_enabled
            && self.writes_since_prune >= RETENTION_WRITE_BATCH_THRESHOLD
            && now.saturating_duration_since(self.last_prune) >= RETENTION_WRITE_MIN_INTERVAL
        {
            return Some(RetentionPruneReason::WriteBurst);
        }
        None
    }

    pub(crate) fn next_due_in(&self, now: Instant, max_items_enabled: bool) -> Duration {
        let mut next = MAINTENANCE_INTERVAL
            .saturating_sub(now.saturating_duration_since(self.last_periodic_maintenance));
        if !self.startup_prune_done {
            let startup_rem = STARTUP_RETENTION_DELAY
                .saturating_sub(now.saturating_duration_since(self.started_at));
            next = next.min(startup_rem);
        }
        if max_items_enabled && self.writes_since_prune >= RETENTION_WRITE_BATCH_THRESHOLD {
            let burst_rem = RETENTION_WRITE_MIN_INTERVAL
                .saturating_sub(now.saturating_duration_since(self.last_prune));
            next = next.min(burst_rem);
        }
        next
    }

    pub(crate) fn mark_completed(&mut self, now: Instant, reason: RetentionPruneReason) {
        self.startup_prune_done = true;
        self.writes_since_prune = 0;
        self.last_prune = now;
        if reason == RetentionPruneReason::PeriodicMaintenance {
            self.last_periodic_maintenance = now;
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct DaemonIdleWaitInputs {
    pub(crate) has_native_wakeup_listener: bool,
    pub(crate) tray_push_driven: bool,
    pub(crate) hotkey_push_driven: bool,
    pub(crate) capsule_needs_fast_poll: bool,
    pub(crate) next_maintenance_in: Duration,
    pub(crate) next_otp_sweep_in: Option<Duration>,
    pub(crate) next_vault_sweep_in: Option<Duration>,
    pub(crate) next_scrubber_in: Option<Duration>,
}

/// Computes how long the non-main-thread-pumped daemon event loop may sleep in `recv_timeout`:
/// - Falls back to [`DAEMON_LOOP_POLL_INTERVAL`] whenever any active subsystem still requires polling.
/// - Sleeps cleanly until the earliest scheduled maintenance/OTP/vault/scrubber deadline when
///   wakeup, tray, and hotkey delivery are all event-driven, eliminating idle 16Hz wakeups.
pub(crate) fn compute_daemon_idle_wait(inputs: DaemonIdleWaitInputs) -> Duration {
    if !inputs.has_native_wakeup_listener
        || !inputs.tray_push_driven
        || !inputs.hotkey_push_driven
        || inputs.capsule_needs_fast_poll
    {
        return DAEMON_LOOP_POLL_INTERVAL;
    }
    let mut wait = inputs.next_maintenance_in.min(MAINTENANCE_INTERVAL);
    if let Some(d) = inputs.next_otp_sweep_in {
        wait = wait.min(d);
    }
    if let Some(d) = inputs.next_vault_sweep_in {
        wait = wait.min(d);
    }
    if let Some(d) = inputs.next_scrubber_in {
        wait = wait.min(d);
    }
    wait.clamp(DAEMON_MIN_IDLE_WAIT, MAINTENANCE_INTERVAL)
}

/// Bounded in-memory zeroizing DEK cache allowing ephemeral UI workers to resume a
/// `PromptWithTimeout` vault session across restarts without re-prompting before timeout.
///
/// Passive queries strictly enforce timeout and return remaining TTL without renewing
/// `last_active`; only explicit user vault actions (`touch_activity`) renew idle expiration.
#[derive(Default)]
pub(crate) struct DaemonVaultDekCache {
    slot: Option<(Zeroizing<[u8; 32]>, Instant)>,
}

impl DaemonVaultDekCache {
    pub(crate) fn put(&mut self, dek: Zeroizing<[u8; 32]>, _cfg: &AppConfig) {
        self.put_at(dek, Instant::now());
    }

    pub(crate) fn put_at(&mut self, dek: Zeroizing<[u8; 32]>, now: Instant) {
        self.slot = Some((dek, now));
    }

    /// Passively queries the cached DEK without renewing `last_active`, returning both the
    /// zeroizing DEK and the remaining timeout milliseconds when `PromptWithTimeout` is active.
    pub(crate) fn query_passive(
        &mut self,
        cfg: &AppConfig,
    ) -> Option<(Zeroizing<[u8; 32]>, Option<u64>)> {
        self.query_passive_at(cfg, Instant::now())
    }

    pub(crate) fn query_passive_at(
        &mut self,
        cfg: &AppConfig,
        now: Instant,
    ) -> Option<(Zeroizing<[u8; 32]>, Option<u64>)> {
        self.expire_if_due_at(cfg, now);
        let (dek, last_active) = self.slot.as_ref()?;
        let remaining_ttl_ms = match cfg.vault_unlock_policy {
            VaultUnlockPolicy::PromptWithTimeout => {
                let timeout = timeout_duration(cfg);
                let elapsed = now.saturating_duration_since(*last_active);
                let rem = timeout.checked_sub(elapsed)?;
                let rem_ms = u64::try_from(rem.as_millis()).unwrap_or(u64::MAX);
                if rem_ms == 0 {
                    self.clear();
                    return None;
                }
                Some(rem_ms)
            }
            VaultUnlockPolicy::TrustedDeviceNoPrompt | VaultUnlockPolicy::OncePerSession => None,
        };
        Some((Zeroizing::new(**dek), remaining_ttl_ms))
    }

    /// Renews idle expiration on an explicit user vault action if the session has not timed out.
    pub(crate) fn touch_activity(&mut self, cfg: &AppConfig) -> bool {
        self.touch_activity_at(cfg, Instant::now())
    }

    pub(crate) fn touch_activity_at(&mut self, cfg: &AppConfig, now: Instant) -> bool {
        if self.expire_if_due_at(cfg, now) {
            return false;
        }
        let Some((_, last_active)) = self.slot.as_mut() else {
            return false;
        };
        *last_active = now;
        true
    }

    /// Expires and clears the cached DEK when due. Returns `true` when an active DEK transitioned
    /// to expired so the daemon can proactively notify any running UI worker.
    pub(crate) fn expire_if_due(&mut self, cfg: &AppConfig) -> bool {
        self.expire_if_due_at(cfg, Instant::now())
    }

    pub(crate) fn expire_if_due_at(&mut self, cfg: &AppConfig, now: Instant) -> bool {
        let Some((_, last_active)) = self.slot.as_ref() else {
            return false;
        };
        match cfg.vault_unlock_policy {
            VaultUnlockPolicy::PromptWithTimeout => {
                if now.saturating_duration_since(*last_active) >= timeout_duration(cfg) {
                    self.clear();
                    return true;
                }
                false
            }
            VaultUnlockPolicy::TrustedDeviceNoPrompt | VaultUnlockPolicy::OncePerSession => false,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.slot = None;
    }

    pub(crate) fn is_populated(&self) -> bool {
        self.slot.is_some()
    }
}

fn timeout_duration(cfg: &AppConfig) -> Duration {
    let mins = u64::from(cfg.vault_timeout_minutes.clamp(1, 1_440));
    Duration::from_secs(mins.saturating_mul(60))
}

/// Low-frequency scheduler driving headless one-shot update checks from the zero-GPU thin daemon
/// without linking TLS/HTTP stacks into the resident process.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DaemonUpdateCheckScheduler {
    next_due_at: Instant,
    in_flight: bool,
    has_completed_attempt: bool,
}

impl DaemonUpdateCheckScheduler {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            next_due_at: now + DAEMON_UPDATE_INITIAL_DELAY,
            in_flight: false,
            has_completed_attempt: false,
        }
    }

    pub(crate) fn should_trigger(&self, now: Instant, enabled: bool) -> bool {
        enabled && !self.in_flight && now >= self.next_due_at
    }

    pub(crate) fn mark_started(&mut self) {
        self.in_flight = true;
    }

    pub(crate) fn mark_finished(&mut self, now: Instant, succeeded: bool) {
        self.in_flight = false;
        let delay = if !self.has_completed_attempt && !succeeded {
            DAEMON_UPDATE_RETRY_DELAY
        } else {
            DAEMON_UPDATE_PERIODIC_INTERVAL
        };
        self.has_completed_attempt = true;
        self.next_due_at = now + delay;
    }
}

/// Trigger source tracked by [`AutoWebDavSyncScheduler`] without depending on `cbx-sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoSyncTriggerKind {
    Periodic,
    Mutation,
    PanelSummon,
}

impl AutoSyncTriggerKind {
    pub(crate) const fn cli_token(self) -> &'static str {
        match self {
            Self::Periodic => "periodic",
            Self::Mutation => "mutation",
            Self::PanelSummon => "summon",
        }
    }
}

/// Direction plan emitted by [`AutoWebDavSyncScheduler::mark_started_plan`] without linking `cbx-sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutoSyncDirectionToken {
    PushOnly,
    PullOnly,
    Bidirectional,
}

impl AutoSyncDirectionToken {
    pub(crate) const fn cli_token(self) -> &'static str {
        match self {
            Self::PushOnly => "push",
            Self::PullOnly => "pull",
            Self::Bidirectional => "both",
        }
    }
}

/// Pure low-power scheduler for background automatic E2EE WebDAV synchronization shared by both
/// the single-process desktop runtime and the zero-GPU resident thin daemon.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AutoWebDavSyncScheduler {
    next_due_at: Option<Instant>,
    last_finished_at: Option<Instant>,
    in_flight: bool,
    pending_local_mutation: bool,
    pending_trigger: AutoSyncTriggerKind,
}

impl AutoWebDavSyncScheduler {
    pub(crate) fn new(now: Instant, cadence: WebDavSyncCadence) -> Self {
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
    pub(crate) fn note_local_mutation(&mut self, now: Instant, cadence: WebDavSyncCadence) {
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
    pub(crate) fn arm_soon(&mut self, now: Instant, cadence: WebDavSyncCadence) {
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
    pub(crate) fn on_cadence_changed(&mut self, now: Instant, cadence: WebDavSyncCadence) {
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
    pub(crate) fn request_summon_pull(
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
    pub(crate) fn request_summon_pull_for_cfg(&mut self, now: Instant, cfg: &AppConfig) -> bool {
        self.request_summon_pull(
            now,
            cfg.webdav_sync_enabled,
            !cfg.webdav_endpoint_url.trim().is_empty(),
            cfg.webdav_pull_on_summon,
            cfg.webdav_sync_cadence,
        )
    }

    pub(crate) fn is_in_flight(&self) -> bool {
        self.in_flight
    }

    pub(crate) fn should_trigger(
        &self,
        now: Instant,
        enabled: bool,
        endpoint_configured: bool,
    ) -> bool {
        enabled
            && endpoint_configured
            && !self.in_flight
            && self.next_due_at.is_some_and(|due| now >= due)
    }

    pub(crate) fn next_due_in(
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
    pub(crate) fn mark_started_plan(&mut self) -> (AutoSyncTriggerKind, AutoSyncDirectionToken) {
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

    #[cfg(test)]
    pub(crate) fn mark_started(&mut self) -> AutoSyncTriggerKind {
        self.mark_started_plan().0
    }

    #[cfg(test)]
    pub(crate) fn mark_finished(
        &mut self,
        now: Instant,
        succeeded: bool,
        cadence: WebDavSyncCadence,
    ) {
        self.mark_finished_with_backoff(now, succeeded, None, cadence);
    }

    /// Records completion of a background or manual sync cycle, respecting explicit HTTP `429/503`
    /// `Retry-After` backoff durations when present.
    pub(crate) fn mark_finished_with_backoff(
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

pub(crate) const DAEMON_PUMP_ACTIVE_INTERVAL: Duration = Duration::from_millis(12);
pub(crate) const DAEMON_PUMP_CAPSULE_IDLE_INTERVAL: Duration = Duration::from_millis(100);
pub(crate) const DAEMON_PUMP_DEEP_IDLE_INTERVAL: Duration = Duration::from_millis(250);

/// Selects the main-thread event-pump timeout on platforms whose resident daemon pumps native
/// UI events directly (macOS AppKit), balancing responsive dragging/mouse-hold with low idle CPU.
pub(crate) const fn compute_main_thread_daemon_pump_timeout(
    fast_poll: bool,
    native_capsule_visible: bool,
    worker_active: bool,
) -> Duration {
    if fast_poll {
        DAEMON_PUMP_ACTIVE_INTERVAL
    } else if native_capsule_visible || worker_active {
        DAEMON_PUMP_CAPSULE_IDLE_INTERVAL
    } else {
        DAEMON_PUMP_DEEP_IDLE_INTERVAL
    }
}

/// Lifecycle state of the current ephemeral UI worker slot used to decide message dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerSlotState {
    Absent,
    Starting,
    Ready,
    ExitingStandbyHandoff,
}

/// Action the resident thin daemon should take when dispatching a wake/toggle/settings message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkerDispatchPlan {
    /// Forward the message over stdin to the live, ready worker.
    ForwardToActive,
    /// Ignore a redundant Show/Toggle pressed while a brand-new worker is still booting so the
    /// freshly spawned panel is not immediately dismissed right after its first paint.
    SuppressDuplicateWhileStarting,
    /// Retire the exiting standby-handoff worker without writing to its closing pipe and spawn a
    /// fresh worker immediately so the user's wakeup shortcut is never swallowed.
    RetireExitingAndSpawnNew,
    /// Spawn a new ephemeral UI worker because none is currently active.
    SpawnNew,
}

/// Pure decision function governing ephemeral worker dispatch across cold start and standby handoff.
pub(crate) const fn decide_worker_dispatch(
    slot: WorkerSlotState,
    is_panel_show_or_toggle: bool,
) -> WorkerDispatchPlan {
    match slot {
        WorkerSlotState::Absent => WorkerDispatchPlan::SpawnNew,
        WorkerSlotState::ExitingStandbyHandoff => WorkerDispatchPlan::RetireExitingAndSpawnNew,
        WorkerSlotState::Starting => {
            if is_panel_show_or_toggle {
                WorkerDispatchPlan::SuppressDuplicateWhileStarting
            } else {
                WorkerDispatchPlan::ForwardToActive
            }
        }
        WorkerSlotState::Ready => WorkerDispatchPlan::ForwardToActive,
    }
}

/// Builds localized native tray menu labels for the resident thin daemon.
pub(crate) fn build_daemon_tray_labels(
    paused: bool,
    ignore_next_armed: bool,
) -> cbx_model::NativeTrayLabels {
    let pause_toggle = if paused {
        crate::t!("tray.resume").into_owned()
    } else {
        crate::t!("tray.pause_manual").into_owned()
    };
    let ignore_next_copy = if ignore_next_armed {
        crate::t!("tray.ignore_next_copy_armed").into_owned()
    } else {
        crate::t!("tray.ignore_next_copy").into_owned()
    };
    cbx_model::NativeTrayLabels {
        show_hide: crate::t!("tray.show_hide").into_owned(),
        pause_toggle,
        ignore_next_copy,
        settings: crate::t!("tray.settings").into_owned(),
        quit: crate::t!("tray.quit").into_owned(),
    }
}

/// Parses the `pulled=<N>` marker emitted on stdout by `--sync-webdav-once`.
pub(crate) fn parse_sync_once_pulled_count(stdout: &str) -> usize {
    stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("pulled="))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
}

/// Parses an optional `retry_after=<SECS>` marker emitted on stdout by `--sync-webdav-once`
/// whenever the remote WebDAV provider responds with HTTP `429` or `503`.
pub(crate) fn parse_sync_once_retry_after_secs(stdout: &str) -> Option<u64> {
    stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("retry_after="))
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&secs| secs > 0)
}

/// Executes the sibling GUI binary with `--sync-webdav-once` so the resident thin daemon stays
/// free of TLS/HTTP stacks while supporting direction-aware sync and `Retry-After` propagation.
pub(crate) fn run_daemon_sync_once_subprocess(
    platform: &cbx_platform::PlatformBundle,
    data_dir_arg: Option<&std::path::Path>,
    trigger_token: &str,
    direction_token: &str,
) -> (bool, usize, Option<u64>) {
    let Ok(cur) = std::env::current_exe() else {
        return (false, 0, None);
    };
    let ui_bin = super::resolve_sibling_ui_binary(&cur);
    let mut cmd = std::process::Command::new(ui_bin);
    cmd.arg(super::SYNC_WEBDAV_ONCE_CLI_FLAG)
        .arg(format!("--sync-trigger={trigger_token}"))
        .arg(format!("--sync-direction={direction_token}"));
    if let Some(dir) = data_dir_arg {
        cmd.arg("--data-dir").arg(dir);
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    platform.system.configure_background_child_command(&mut cmd);
    match cmd.output() {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if out.status.success() {
                (true, parse_sync_once_pulled_count(&stdout), None)
            } else {
                (false, 0, parse_sync_once_retry_after_secs(&stdout))
            }
        }
        Err(_) => (false, 0, None),
    }
}

/// Internal lifecycle hook abstracting retiring child processes for deterministic unit tests.
pub(crate) trait RetiringWorkerHandle {
    fn worker_pid(&self) -> u32;
    fn poll_exited(&mut self) -> std::io::Result<bool>;
    fn force_kill_and_wait(&mut self);
}

impl RetiringWorkerHandle for std::process::Child {
    fn worker_pid(&self) -> u32 {
        self.id()
    }

    fn poll_exited(&mut self) -> std::io::Result<bool> {
        self.try_wait().map(|status| status.is_some())
    }

    fn force_kill_and_wait(&mut self) {
        let _ = self.kill();
        let _ = self.wait();
    }
}

/// Computes UI worker launch environment overrides while honoring GPU-affinity fallback.
pub(crate) fn resolve_worker_env_overrides(
    platform: &cbx_platform::PlatformBundle,
    gpu_affinity_disabled: bool,
) -> Vec<(String, String)> {
    if gpu_affinity_disabled {
        return Vec::new();
    }
    platform.system.ui_worker_launch_env_overrides()
}

/// Reaps retiring UI workers: removes already-exited children and forcefully terminates any
/// worker still alive past `grace` so duplicate `ClipboardX-ui` processes can never accumulate.
pub(crate) fn reap_retiring_workers<W: RetiringWorkerHandle>(
    retiring: &mut Vec<(W, Instant)>,
    now: Instant,
    grace: Duration,
) -> usize {
    let mut force_killed = 0usize;
    retiring.retain_mut(|(worker, retired_at)| match worker.poll_exited() {
        Ok(true) => false,
        Ok(false) => {
            if now.saturating_duration_since(*retired_at) >= grace {
                tracing::warn!(
                    pid = worker.worker_pid(),
                    grace_ms = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX),
                    "retiring UI worker exceeded exit grace window; forcing termination"
                );
                worker.force_kill_and_wait();
                force_killed = force_killed.saturating_add(1);
                false
            } else {
                true
            }
        }
        Err(err) => {
            tracing::warn!(
                pid = worker.worker_pid(),
                error = %err,
                "failed to poll retiring UI worker status; forcing termination"
            );
            worker.force_kill_and_wait();
            force_killed = force_killed.saturating_add(1);
            false
        }
    });
    force_killed
}

/// Forcefully terminates and reaps every remaining retiring UI worker during daemon shutdown.
pub(crate) fn terminate_all_retiring_workers<W: RetiringWorkerHandle>(
    retiring: &mut Vec<(W, Instant)>,
) {
    for (mut worker, _) in retiring.drain(..) {
        worker.force_kill_and_wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_vault_dek_cache_honors_timeout_and_manual_clear() {
        let mut cache = DaemonVaultDekCache::default();
        let t0 = Instant::now();
        let mut cfg = AppConfig {
            vault_unlock_policy: VaultUnlockPolicy::OncePerSession,
            ..AppConfig::default()
        };
        cache.put_at(Zeroizing::new([0xAB; 32]), t0);
        let first = cache.query_passive_at(&cfg, t0);
        assert_eq!(first.as_ref().map(|(d, _)| **d), Some([0xAB; 32]));
        assert_eq!(first.as_ref().and_then(|(_, rem)| *rem), None);

        cfg.vault_unlock_policy = VaultUnlockPolicy::PromptWithTimeout;
        cfg.vault_timeout_minutes = 15;
        cache.put_at(Zeroizing::new([0xCD; 32]), t0);
        let second = cache.query_passive_at(&cfg, t0 + Duration::from_secs(60));
        assert_eq!(second.as_ref().map(|(d, _)| **d), Some([0xCD; 32]));
        assert_eq!(
            second.as_ref().and_then(|(_, rem)| *rem),
            Some(14 * 60 * 1_000)
        );
        cache.clear();
        assert!(
            cache
                .query_passive_at(&cfg, t0 + Duration::from_secs(61))
                .is_none()
        );
    }

    #[test]
    fn counterexample_passive_panel_summons_never_extend_vault_timeout_in_dual_process() {
        let t0 = Instant::now();
        let cfg = AppConfig {
            vault_unlock_policy: VaultUnlockPolicy::PromptWithTimeout,
            vault_timeout_minutes: 1,
            ..AppConfig::default()
        };
        let mut cache = DaemonVaultDekCache::default();
        cache.put_at(Zeroizing::new([0x42; 32]), t0);

        // Summoning the normal clipboard panel at 25s and 50s invokes `query_passive_at`
        // without touching the vault; remaining TTL must strictly decrease and expire at 60s.
        let r1 = cache.query_passive_at(&cfg, t0 + Duration::from_secs(25));
        assert_eq!(r1.as_ref().and_then(|(_, rem)| *rem), Some(35_000));

        let r2 = cache.query_passive_at(&cfg, t0 + Duration::from_secs(50));
        assert_eq!(r2.as_ref().and_then(|(_, rem)| *rem), Some(10_000));

        assert!(
            cache
                .query_passive_at(&cfg, t0 + Duration::from_secs(60))
                .is_none(),
            "passive panel summons must never keep a 1-minute vault session alive past 60s"
        );
        assert!(!cache.is_populated());
    }

    #[test]
    fn property_passive_queries_strictly_preserve_deadline_while_explicit_touch_renews() {
        let t0 = Instant::now();
        let mut seed: u64 = 0x2026_1216_5031_0001;
        for _ in 0..200 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let timeout_mins = ((seed % 10) + 1) as u32;
            let timeout_secs = u64::from(timeout_mins) * 60;
            let cfg = AppConfig {
                vault_unlock_policy: VaultUnlockPolicy::PromptWithTimeout,
                vault_timeout_minutes: timeout_mins,
                ..AppConfig::default()
            };
            let mut cache = DaemonVaultDekCache::default();
            cache.put_at(Zeroizing::new([0x7E; 32]), t0);

            let mut model_active_at: Option<u64> = Some(0);
            let mut now_secs: u64 = 0;

            for _ in 0..16 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                now_secs += (seed % 45) + 1;
                let now = t0 + Duration::from_secs(now_secs);
                let is_expired =
                    model_active_at.is_none_or(|act| now_secs.saturating_sub(act) >= timeout_secs);
                if is_expired {
                    model_active_at = None;
                }

                match (seed >> 8) % 3 {
                    0 => {
                        let got = cache.query_passive_at(&cfg, now);
                        match model_active_at {
                            Some(act) => {
                                let expected_rem_ms = (timeout_secs - (now_secs - act)) * 1_000;
                                assert_eq!(
                                    got.as_ref().and_then(|(_, rem)| *rem),
                                    Some(expected_rem_ms)
                                );
                            }
                            None => assert!(got.is_none()),
                        }
                    }
                    1 => {
                        let renewed = cache.touch_activity_at(&cfg, now);
                        assert_eq!(renewed, model_active_at.is_some());
                        if renewed {
                            model_active_at = Some(now_secs);
                        }
                    }
                    _ => {
                        let expired_now = cache.expire_if_due_at(&cfg, now);
                        assert_eq!(cache.is_populated(), model_active_at.is_some());
                        if model_active_at.is_some() {
                            assert!(!expired_now);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn gpu_affinity_fail_open_retries_only_when_unready_with_active_overrides() {
        assert!(should_retry_without_gpu_affinity(false, true, false));
        assert!(!should_retry_without_gpu_affinity(true, true, false));
        assert!(!should_retry_without_gpu_affinity(false, false, false));
        assert!(!should_retry_without_gpu_affinity(false, true, true));
    }

    #[test]
    fn counterexample_native_wakeup_listener_disables_file_polling_and_60ms_blind_wakeups() {
        assert!(!should_poll_wakeup_signal_file(true));
        assert!(should_poll_wakeup_signal_file(false));

        let idle = compute_daemon_idle_wait(DaemonIdleWaitInputs {
            has_native_wakeup_listener: true,
            tray_push_driven: true,
            hotkey_push_driven: true,
            capsule_needs_fast_poll: false,
            next_maintenance_in: MAINTENANCE_INTERVAL,
            next_otp_sweep_in: None,
            next_vault_sweep_in: None,
            next_scrubber_in: None,
        });
        assert_eq!(idle, MAINTENANCE_INTERVAL);

        let fallback = compute_daemon_idle_wait(DaemonIdleWaitInputs {
            has_native_wakeup_listener: true,
            tray_push_driven: true,
            hotkey_push_driven: false,
            capsule_needs_fast_poll: false,
            next_maintenance_in: MAINTENANCE_INTERVAL,
            next_otp_sweep_in: None,
            next_vault_sweep_in: None,
            next_scrubber_in: None,
        });
        assert_eq!(fallback, DAEMON_LOOP_POLL_INTERVAL);

        // Armed 30s confidential scrubber must shorten idle sleep from 60s to <= 30s.
        let scrub_wait = compute_daemon_idle_wait(DaemonIdleWaitInputs {
            has_native_wakeup_listener: true,
            tray_push_driven: true,
            hotkey_push_driven: true,
            capsule_needs_fast_poll: false,
            next_maintenance_in: MAINTENANCE_INTERVAL,
            next_otp_sweep_in: None,
            next_vault_sweep_in: None,
            next_scrubber_in: Some(Duration::from_secs(30)),
        });
        assert_eq!(scrub_wait, Duration::from_secs(30));
    }

    #[test]
    fn property_daemon_idle_wait_honors_push_fallback_and_earliest_deadline_bounds() {
        let mut seed: u64 = 0x2026_1215_D001_0039;
        for _ in 0..256 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let has_native_wakeup_listener = (seed & 1) != 0;
            let tray_push_driven = (seed & 2) != 0;
            let hotkey_push_driven = (seed & 4) != 0;
            let capsule_needs_fast_poll = (seed & 8) != 0;
            let maint = Duration::from_millis(((seed >> 8) % 90_000) + 1);
            let otp = ((seed & 16) != 0).then(|| Duration::from_millis((seed >> 16) % 10_000));
            let vault = ((seed & 32) != 0).then(|| Duration::from_millis((seed >> 24) % 5_000));
            let scrub = ((seed & 64) != 0).then(|| Duration::from_millis((seed >> 32) % 30_000));

            let got = compute_daemon_idle_wait(DaemonIdleWaitInputs {
                has_native_wakeup_listener,
                tray_push_driven,
                hotkey_push_driven,
                capsule_needs_fast_poll,
                next_maintenance_in: maint,
                next_otp_sweep_in: otp,
                next_vault_sweep_in: vault,
                next_scrubber_in: scrub,
            });
            if !has_native_wakeup_listener
                || !tray_push_driven
                || !hotkey_push_driven
                || capsule_needs_fast_poll
            {
                assert_eq!(got, DAEMON_LOOP_POLL_INTERVAL);
            } else {
                let mut expected = maint.min(MAINTENANCE_INTERVAL);
                for d in [otp, vault, scrub].into_iter().flatten() {
                    expected = expected.min(d);
                }
                let expected = expected.clamp(DAEMON_MIN_IDLE_WAIT, MAINTENANCE_INTERVAL);
                assert_eq!(got, expected);
                assert!(got >= DAEMON_MIN_IDLE_WAIT && got <= MAINTENANCE_INTERVAL);
            }
        }
    }

    #[test]
    fn counterexample_retention_tracker_prunes_at_startup_and_burst_writes_without_waiting_60s() {
        let t0 = Instant::now();
        let mut tracker = RetentionPruneTracker::new(t0);

        assert_eq!(tracker.due_reason(t0 + Duration::from_secs(2), true), None);
        assert_eq!(
            tracker.due_reason(t0 + STARTUP_RETENTION_DELAY, true),
            Some(RetentionPruneReason::StartupSweep)
        );
        tracker.mark_completed(
            t0 + STARTUP_RETENTION_DELAY,
            RetentionPruneReason::StartupSweep,
        );

        tracker.record_writes(RETENTION_WRITE_BATCH_THRESHOLD);
        assert_eq!(tracker.due_reason(t0 + Duration::from_secs(4), true), None);
        assert_eq!(
            tracker.due_reason(t0 + Duration::from_secs(5), true),
            Some(RetentionPruneReason::WriteBurst)
        );
        assert_eq!(tracker.due_reason(t0 + Duration::from_secs(5), false), None);
        tracker.mark_completed(
            t0 + Duration::from_secs(5),
            RetentionPruneReason::WriteBurst,
        );
        assert_eq!(tracker.due_reason(t0 + Duration::from_secs(10), true), None);
        assert_eq!(
            tracker.due_reason(t0 + MAINTENANCE_INTERVAL, true),
            Some(RetentionPruneReason::PeriodicMaintenance)
        );
    }

    #[test]
    fn property_retention_tracker_enforces_burst_threshold_and_rate_limit() {
        let t0 = Instant::now();
        for writes in [0usize, 1, 16, 31, 32, 64, 300] {
            for elapsed_secs in [0u64, 1, 2, 3, 10, 59, 60] {
                for max_items_enabled in [false, true] {
                    let mut tracker = RetentionPruneTracker::new(t0);
                    tracker.mark_completed(t0, RetentionPruneReason::StartupSweep);
                    tracker.record_writes(writes);
                    let now = t0 + Duration::from_secs(elapsed_secs);
                    let reason = tracker.due_reason(now, max_items_enabled);
                    if elapsed_secs >= MAINTENANCE_INTERVAL.as_secs() {
                        assert_eq!(reason, Some(RetentionPruneReason::PeriodicMaintenance));
                    } else if max_items_enabled
                        && writes >= RETENTION_WRITE_BATCH_THRESHOLD
                        && elapsed_secs >= RETENTION_WRITE_MIN_INTERVAL.as_secs()
                    {
                        assert_eq!(reason, Some(RetentionPruneReason::WriteBurst));
                    } else {
                        assert_eq!(reason, None);
                    }
                }
            }
        }
    }

    #[test]
    fn counterexample_daemon_update_scheduler_waits_initial_delay_and_backs_off_on_failure() {
        let t0 = Instant::now();
        let mut sched = DaemonUpdateCheckScheduler::new(t0);

        assert!(!sched.should_trigger(t0 + Duration::from_secs(29), true));
        assert!(!sched.should_trigger(t0 + DAEMON_UPDATE_INITIAL_DELAY, false));
        assert!(sched.should_trigger(t0 + DAEMON_UPDATE_INITIAL_DELAY, true));

        sched.mark_started();
        assert!(!sched.should_trigger(t0 + Duration::from_secs(40), true));

        // First failure retries once after 10 minutes instead of spinning.
        let t1 = t0 + Duration::from_secs(35);
        sched.mark_finished(t1, false);
        assert!(!sched.should_trigger(t1 + Duration::from_secs(599), true));
        assert!(sched.should_trigger(t1 + DAEMON_UPDATE_RETRY_DELAY, true));

        // Subsequent completion waits full 12 hours.
        let t2 = t1 + DAEMON_UPDATE_RETRY_DELAY;
        sched.mark_started();
        sched.mark_finished(t2, true);
        assert!(!sched.should_trigger(t2 + Duration::from_secs(60 * 60), true));
        assert!(sched.should_trigger(t2 + DAEMON_UPDATE_PERIODIC_INTERVAL, true));
    }

    #[test]
    fn counterexample_auto_webdav_sync_scheduler_gates_on_enabled_endpoint_and_debounces_writes() {
        let t0 = Instant::now();
        let power_saver = WebDavSyncCadence::PowerSaver;
        let mut sched = AutoWebDavSyncScheduler::new(t0, power_saver);

        // Disabled toggle or empty endpoint must never trigger and return None for idle sleep.
        assert!(!sched.should_trigger(t0 + Duration::from_secs(600), false, true));
        assert!(!sched.should_trigger(t0 + Duration::from_secs(600), true, false));
        assert_eq!(sched.next_due_in(t0, false, true), None);
        assert_eq!(sched.next_due_in(t0, true, false), None);

        // PowerSaver default: 15s initial delay, 5s PushOnly write debounce, 10m fallback pull.
        let initial_delay = Duration::from_secs(power_saver.initial_delay_secs().unwrap_or(0));
        let periodic_interval =
            Duration::from_secs(power_saver.periodic_interval_secs().unwrap_or(0));
        let mutation_debounce =
            Duration::from_secs(power_saver.mutation_debounce_secs().unwrap_or(0));
        let retry_delay = Duration::from_secs(power_saver.retry_delay_secs());

        assert!(!sched.should_trigger(t0 + Duration::from_secs(14), true, true));
        assert!(sched.should_trigger(t0 + initial_delay, true, true));

        // Periodic tick dispatches PullOnly when no local mutation happened.
        let t1 = t0 + initial_delay;
        assert_eq!(
            sched.mark_started_plan(),
            (
                AutoSyncTriggerKind::Periodic,
                AutoSyncDirectionToken::PullOnly
            )
        );
        assert!(!sched.should_trigger(t1 + Duration::from_secs(600), true, true));
        sched.mark_finished(t1, true, power_saver);
        assert!(!sched.should_trigger(t1 + Duration::from_secs(599), true, true));
        assert!(sched.should_trigger(t1 + periodic_interval, true, true));

        // Local mutation accelerates next sync to 5s debounce and dispatches PushOnly.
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
        sched.mark_finished(t_fail, false, power_saver);
        assert!(!sched.should_trigger(t_fail + Duration::from_secs(179), true, true));
        assert!(sched.should_trigger(t_fail + retry_delay, true, true));

        // Explicit 429 Retry-After overrides default cadence backoff.
        let t_rl = t_fail + retry_delay;
        let _ = sched.mark_started_plan();
        sched.mark_finished_with_backoff(t_rl, false, Some(95), power_saver);
        assert!(!sched.should_trigger(t_rl + Duration::from_secs(94), true, true));
        assert!(sched.should_trigger(t_rl + Duration::from_secs(95), true, true));

        // Enabling at runtime arms a 5s expedited initial sync.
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

        // Zero background timer even after local copy or hours elapsed.
        assert_eq!(sched.next_due_in(t0, true, true), None);
        sched.note_local_mutation(t0 + Duration::from_secs(10), on_demand);
        assert_eq!(
            sched.next_due_in(t0 + Duration::from_secs(3600), true, true),
            None
        );
        assert!(!sched.should_trigger(t0 + Duration::from_secs(3600), true, true));

        // Panel summon still wakes OnDemand immediately and runs Bidirectional when dirty.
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
        sched.mark_finished(t_summon, true, on_demand);
        assert_eq!(sched.next_due_in(t_summon, true, true), None);

        // Backward compatibility: legacy `balanced` config string deserializes into OnDemand.
        let parsed: WebDavSyncCadence =
            serde_json::from_str("\"balanced\"").unwrap_or(WebDavSyncCadence::Realtime);
        assert_eq!(parsed, WebDavSyncCadence::OnDemand);
    }

    #[test]
    fn counterexample_realtime_cadence_and_panel_summon_pull_respect_cooldowns() {
        let t0 = Instant::now();
        let realtime = WebDavSyncCadence::Realtime;
        let mut sched = AutoWebDavSyncScheduler::new(t0, WebDavSyncCadence::PowerSaver);

        // Switching from PowerSaver to Realtime immediately pulls the due deadline closer.
        sched.on_cadence_changed(t0, realtime);
        assert!(sched.should_trigger(t0 + Duration::from_secs(30), true, true));

        // Complete a sync, then summon panel inside the 3s cooldown -> suppressed.
        let t1 = t0 + Duration::from_secs(30);
        let _ = sched.mark_started();
        sched.mark_finished(t1, true, realtime);
        assert!(!sched.request_summon_pull(
            t1 + Duration::from_secs(2),
            true,
            true,
            true,
            realtime
        ));
        // Opted-out pull_on_summon stays silent even after cooldown.
        assert!(!sched.request_summon_pull(
            t1 + Duration::from_secs(5),
            true,
            true,
            false,
            realtime
        ));
        // Once cooldown passes, summon pull arms immediately with PanelSummon trigger.
        let t2 = t1 + Duration::from_secs(3);
        assert!(sched.request_summon_pull(t2, true, true, true, realtime));
        assert!(sched.should_trigger(t2, true, true));
        assert_eq!(sched.mark_started(), AutoSyncTriggerKind::PanelSummon);

        // Realtime mutation debounce is 2 seconds.
        sched.mark_finished(t2, true, realtime);
        let t3 = t2 + Duration::from_secs(1);
        sched.note_local_mutation(t3, realtime);
        assert!(!sched.should_trigger(t3 + Duration::from_secs(1), true, true));
        assert!(sched.should_trigger(t3 + Duration::from_secs(2), true, true));

        // Manual sync updates cooldown so an immediate summon does not fire a duplicate pull.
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

    #[test]
    fn property_parse_sync_once_pulled_count_and_retry_after_handle_arbitrary_stdout_lines() {
        assert_eq!(parse_sync_once_pulled_count(""), 0);
        assert_eq!(parse_sync_once_pulled_count("pulled=0\n"), 0);
        assert_eq!(parse_sync_once_pulled_count("noise\npulled=17\r\n"), 17);
        assert_eq!(parse_sync_once_pulled_count("pulled=notanumber"), 0);
        assert_eq!(parse_sync_once_retry_after_secs(""), None);
        assert_eq!(parse_sync_once_retry_after_secs("retry_after=0\n"), None);
        assert_eq!(
            parse_sync_once_retry_after_secs("warn\nretry_after=120\r\n"),
            Some(120)
        );
    }

    #[test]
    fn counterexample_worker_dispatch_prevents_handoff_drop_and_cold_start_double_toggle() {
        // Pressing summon during standby handoff MUST retire the exiting worker and spawn fresh.
        assert_eq!(
            decide_worker_dispatch(WorkerSlotState::ExitingStandbyHandoff, true),
            WorkerDispatchPlan::RetireExitingAndSpawnNew
        );
        assert_eq!(
            decide_worker_dispatch(WorkerSlotState::ExitingStandbyHandoff, false),
            WorkerDispatchPlan::RetireExitingAndSpawnNew
        );
        // Pressing TogglePanel again before the freshly spawned worker signals Ready must be
        // suppressed so it never toggles the brand-new panel closed on first frame.
        assert_eq!(
            decide_worker_dispatch(WorkerSlotState::Starting, true),
            WorkerDispatchPlan::SuppressDuplicateWhileStarting
        );
        // OpenSettings while starting is still forwarded.
        assert_eq!(
            decide_worker_dispatch(WorkerSlotState::Starting, false),
            WorkerDispatchPlan::ForwardToActive
        );
        assert_eq!(
            decide_worker_dispatch(WorkerSlotState::Ready, true),
            WorkerDispatchPlan::ForwardToActive
        );
        assert_eq!(
            decide_worker_dispatch(WorkerSlotState::Absent, true),
            WorkerDispatchPlan::SpawnNew
        );
    }

    #[test]
    fn property_main_thread_daemon_pump_timeout_scales_down_when_idle() {
        assert_eq!(
            compute_main_thread_daemon_pump_timeout(true, false, false),
            DAEMON_PUMP_ACTIVE_INTERVAL
        );
        assert_eq!(
            compute_main_thread_daemon_pump_timeout(false, true, false),
            DAEMON_PUMP_CAPSULE_IDLE_INTERVAL
        );
        assert_eq!(
            compute_main_thread_daemon_pump_timeout(false, false, true),
            DAEMON_PUMP_CAPSULE_IDLE_INTERVAL
        );
        assert_eq!(
            compute_main_thread_daemon_pump_timeout(false, false, false),
            DAEMON_PUMP_DEEP_IDLE_INTERVAL
        );
    }

    struct FakeRetiringWorker {
        pid: u32,
        exited: bool,
        poll_err: bool,
        killed: bool,
    }

    impl RetiringWorkerHandle for FakeRetiringWorker {
        fn worker_pid(&self) -> u32 {
            self.pid
        }

        fn poll_exited(&mut self) -> std::io::Result<bool> {
            if self.poll_err {
                return Err(std::io::Error::other("simulated poll failure"));
            }
            Ok(self.exited)
        }

        fn force_kill_and_wait(&mut self) {
            self.killed = true;
            self.exited = true;
        }
    }

    #[test]
    fn counterexample_stalled_retiring_ui_worker_is_force_killed_after_grace_window() {
        let t0 = Instant::now();
        let mut retiring = vec![
            (
                FakeRetiringWorker {
                    pid: 1001,
                    exited: false,
                    poll_err: false,
                    killed: false,
                },
                t0,
            ),
            (
                FakeRetiringWorker {
                    pid: 1002,
                    exited: true,
                    poll_err: false,
                    killed: false,
                },
                t0,
            ),
        ];

        // Before grace expires: exited worker is reaped cleanly, stalled worker waits politely.
        let killed_early = reap_retiring_workers(
            &mut retiring,
            t0 + WORKER_RETIRE_KILL_GRACE - Duration::from_millis(1),
            WORKER_RETIRE_KILL_GRACE,
        );
        assert_eq!(killed_early, 0);
        assert_eq!(retiring.len(), 1);
        assert_eq!(retiring[0].0.pid, 1001);

        // Once grace elapses: stalled worker is force-killed so two UI processes cannot coexist.
        let killed_late = reap_retiring_workers(
            &mut retiring,
            t0 + WORKER_RETIRE_KILL_GRACE,
            WORKER_RETIRE_KILL_GRACE,
        );
        assert_eq!(killed_late, 1);
        assert!(retiring.is_empty());
    }

    #[test]
    fn property_reap_retiring_workers_never_retains_overdue_or_errored_children() {
        let t0 = Instant::now();
        let grace = Duration::from_secs(5);
        for elapsed_secs in [0u64, 2, 4, 5, 10, 30] {
            let mut retiring = vec![
                (
                    FakeRetiringWorker {
                        pid: 1,
                        exited: true,
                        poll_err: false,
                        killed: false,
                    },
                    t0,
                ),
                (
                    FakeRetiringWorker {
                        pid: 2,
                        exited: false,
                        poll_err: true,
                        killed: false,
                    },
                    t0,
                ),
                (
                    FakeRetiringWorker {
                        pid: 3,
                        exited: false,
                        poll_err: false,
                        killed: false,
                    },
                    t0,
                ),
            ];
            let killed =
                reap_retiring_workers(&mut retiring, t0 + Duration::from_secs(elapsed_secs), grace);
            if elapsed_secs >= 5 {
                assert_eq!(killed, 2);
                assert!(retiring.is_empty());
            } else {
                assert_eq!(killed, 1);
                assert_eq!(retiring.len(), 1);
                assert_eq!(retiring[0].0.pid, 3);
            }
            terminate_all_retiring_workers(&mut retiring);
            assert!(retiring.is_empty());
        }
    }
}
