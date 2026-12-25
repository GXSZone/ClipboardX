//! Bounded dual-channel queue limits, byte-budget accounting, cancellation generations, and
//! observability metrics for [`crate::actor::CoreEngineActor`].

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crossbeam_channel::{Sender, TrySendError};

use crate::engine::CoreEngine;

/// Default capacity of the priority control channel (visibility, vault lock, cancel, shutdown).
pub const ENGINE_CONTROL_QUEUE_CAPACITY: usize = 64;

/// Default capacity of the bounded work channel (queries, interactive writes, background jobs).
pub const ENGINE_WORK_QUEUE_CAPACITY: usize = 256;

/// Default cumulative payload byte budget across all queued work items (`64 MiB`).
pub const ENGINE_WORK_QUEUE_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Explicit capacity and byte-budget limits governing [`crate::actor::CoreEngineActor`] queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineQueueLimits {
    pub control_capacity: usize,
    pub work_capacity: usize,
    pub work_max_bytes: usize,
}

impl Default for EngineQueueLimits {
    fn default() -> Self {
        Self {
            control_capacity: ENGINE_CONTROL_QUEUE_CAPACITY,
            work_capacity: ENGINE_WORK_QUEUE_CAPACITY,
            work_max_bytes: ENGINE_WORK_QUEUE_MAX_BYTES,
        }
    }
}

/// Priority and cancellation class of a queued engine work item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineTaskClass {
    /// View query: rejected immediately with `QueueFull` under backpressure.
    Query,
    /// Accepted user/capture write: once enqueued, must run to a terminal reply before shutdown.
    InteractiveWrite,
    /// Low-priority background work (OCR writeback, memory trim, fire-and-forget filter):
    /// rejected under backpressure and skipped immediately on cancellation or shutdown.
    BackgroundWork,
}

/// Read-only snapshot of bounded queue peaks, rejections, cancellations, and completed writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EngineQueueMetricsSnapshot {
    pub control_capacity: usize,
    pub work_capacity: usize,
    pub work_max_bytes: usize,
    pub work_current_depth: usize,
    pub work_peak_depth: usize,
    pub work_current_bytes: usize,
    pub work_peak_bytes: usize,
    pub rejected_queries: u64,
    pub rejected_writes: u64,
    pub rejected_background: u64,
    pub cancelled_tasks: u64,
    pub completed_writes: u64,
}

/// High-priority control commands processed strictly ahead of queued work items.
pub(crate) enum ControlCommand {
    Visibility,
    LockVault,
    CancelBackground,
    WalCheckpointTruncate(Sender<()>),
    Shutdown,
}

/// Work item enqueued on the bounded work channel with explicit class, byte cost, and cancel epoch.
pub(crate) struct WorkEnvelope {
    pub(crate) class: EngineTaskClass,
    pub(crate) estimated_bytes: usize,
    pub(crate) cancel_gen: u64,
    pub(crate) task: Box<dyn FnOnce(&mut CoreEngine) + Send + 'static>,
}

/// Reason a work item could not enter the bounded engine queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnqueueReject {
    QueueFull,
    ByteBudgetExceeded,
    EngineClosed,
}

/// Lock-free accounting and cancellation state shared between producers and the engine loop.
pub(crate) struct EngineQueueAccounting {
    limits: EngineQueueLimits,
    shutting_down: AtomicBool,
    cancel_generation: AtomicU64,
    work_depth: AtomicUsize,
    work_peak_depth: AtomicUsize,
    work_bytes: AtomicUsize,
    work_peak_bytes: AtomicUsize,
    rejected_queries: AtomicU64,
    rejected_writes: AtomicU64,
    rejected_background: AtomicU64,
    cancelled_tasks: AtomicU64,
    completed_writes: AtomicU64,
}

impl EngineQueueAccounting {
    pub(crate) fn new(limits: EngineQueueLimits) -> Self {
        Self {
            limits,
            shutting_down: AtomicBool::new(false),
            cancel_generation: AtomicU64::new(0),
            work_depth: AtomicUsize::new(0),
            work_peak_depth: AtomicUsize::new(0),
            work_bytes: AtomicUsize::new(0),
            work_peak_bytes: AtomicUsize::new(0),
            rejected_queries: AtomicU64::new(0),
            rejected_writes: AtomicU64::new(0),
            rejected_background: AtomicU64::new(0),
            cancelled_tasks: AtomicU64::new(0),
            completed_writes: AtomicU64::new(0),
        }
    }

    pub(crate) fn mark_shutting_down(&self) {
        self.shutting_down.store(true, Ordering::Release);
    }

    pub(crate) fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    pub(crate) fn bump_cancel_generation(&self) -> u64 {
        self.cancel_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub(crate) fn current_cancel_generation(&self) -> u64 {
        self.cancel_generation.load(Ordering::Acquire)
    }

    pub(crate) fn record_cancelled(&self) {
        self.cancelled_tasks.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_completed_write(&self) {
        self.completed_writes.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn record_rejection(&self, class: EngineTaskClass) {
        match class {
            EngineTaskClass::Query => {
                self.rejected_queries.fetch_add(1, Ordering::Relaxed);
            }
            EngineTaskClass::InteractiveWrite => {
                self.rejected_writes.fetch_add(1, Ordering::Relaxed);
            }
            EngineTaskClass::BackgroundWork => {
                self.rejected_background.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Reserves byte budget and enqueues `envelope` via non-blocking `try_send`.
    pub(crate) fn try_enqueue(
        &self,
        tx: &Sender<WorkEnvelope>,
        envelope: WorkEnvelope,
    ) -> Result<(), EnqueueReject> {
        let class = envelope.class;
        if self.is_shutting_down() {
            self.record_rejection(class);
            return Err(EnqueueReject::EngineClosed);
        }

        if !self.try_reserve_slot() {
            self.record_rejection(class);
            return Err(EnqueueReject::QueueFull);
        }

        let cost = envelope.estimated_bytes;
        if !self.try_reserve_bytes(cost) {
            self.work_depth.fetch_sub(1, Ordering::AcqRel);
            self.record_rejection(class);
            return Err(EnqueueReject::ByteBudgetExceeded);
        }

        match tx.try_send(envelope) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => {
                self.work_depth.fetch_sub(1, Ordering::AcqRel);
                self.release_bytes(cost);
                self.record_rejection(class);
                Err(EnqueueReject::QueueFull)
            }
            Err(TrySendError::Disconnected(_)) => {
                self.work_depth.fetch_sub(1, Ordering::AcqRel);
                self.release_bytes(cost);
                self.record_rejection(class);
                Err(EnqueueReject::EngineClosed)
            }
        }
    }

    /// Releases accounting counters when a work envelope is popped by the engine loop.
    pub(crate) fn on_dequeue(&self, estimated_bytes: usize) {
        self.work_depth.fetch_sub(1, Ordering::AcqRel);
        self.release_bytes(estimated_bytes);
    }

    pub(crate) fn snapshot(&self) -> EngineQueueMetricsSnapshot {
        EngineQueueMetricsSnapshot {
            control_capacity: self.limits.control_capacity,
            work_capacity: self.limits.work_capacity,
            work_max_bytes: self.limits.work_max_bytes,
            work_current_depth: self.work_depth.load(Ordering::Acquire),
            work_peak_depth: self.work_peak_depth.load(Ordering::Acquire),
            work_current_bytes: self.work_bytes.load(Ordering::Acquire),
            work_peak_bytes: self.work_peak_bytes.load(Ordering::Acquire),
            rejected_queries: self.rejected_queries.load(Ordering::Relaxed),
            rejected_writes: self.rejected_writes.load(Ordering::Relaxed),
            rejected_background: self.rejected_background.load(Ordering::Relaxed),
            cancelled_tasks: self.cancelled_tasks.load(Ordering::Relaxed),
            completed_writes: self.completed_writes.load(Ordering::Relaxed),
        }
    }

    fn try_reserve_slot(&self) -> bool {
        let max_depth = self.limits.work_capacity.max(1);
        let mut cur = self.work_depth.load(Ordering::Acquire);
        loop {
            if cur >= max_depth {
                return false;
            }
            let next = cur + 1;
            match self.work_depth.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    update_atomic_max(&self.work_peak_depth, next);
                    return true;
                }
                Err(observed) => cur = observed,
            }
        }
    }

    fn try_reserve_bytes(&self, cost: usize) -> bool {
        if cost == 0 {
            return true;
        }
        let max_bytes = self.limits.work_max_bytes;
        let mut cur = self.work_bytes.load(Ordering::Acquire);
        loop {
            let next = cur.saturating_add(cost);
            if next > max_bytes {
                return false;
            }
            match self.work_bytes.compare_exchange_weak(
                cur,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    update_atomic_max(&self.work_peak_bytes, next);
                    return true;
                }
                Err(observed) => cur = observed,
            }
        }
    }

    fn release_bytes(&self, cost: usize) {
        if cost > 0 {
            self.work_bytes.fetch_sub(cost, Ordering::AcqRel);
        }
    }
}

fn update_atomic_max(slot: &AtomicUsize, candidate: usize) {
    let mut prev = slot.load(Ordering::Acquire);
    while candidate > prev {
        match slot.compare_exchange_weak(prev, candidate, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => break,
            Err(observed) => prev = observed,
        }
    }
}

/// Explicit receipt returned immediately by [`crate::CoreEngineActor::lock_vault_with_receipt`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultLockReceipt {
    /// Read authorization was revoked immediately via `VaultEpoch` bump and the coalesced lock
    /// request `request_gen` is guaranteed to execute on the single writer without requiring
    /// extra control messages.
    Accepted {
        request_gen: u64,
        control_wakeup_queued: bool,
    },
    /// The actor control channel was already closed; local read authorization remains revoked,
    /// and the caller must not assume the actor executed the lock.
    Closed { reason: String },
}

impl VaultLockReceipt {
    /// Returns `true` when the actor accepted the coalesced lock request.
    pub const fn is_accepted(&self) -> bool {
        matches!(self, Self::Accepted { .. })
    }
}

/// Lock-free observable status of the actor's coalesced vault-lock control channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultLockControlState {
    pub desired_gen: u64,
    pub applied_gen: u64,
    pub real_lock_executions: u64,
    pub last_error: Option<String>,
    pub closed: bool,
}

/// Coalesced atomic control state ensuring high-priority lock-vault and shutdown requests never
/// block on a saturated control channel and always converge once the writer unblocks.
#[derive(Debug, Default)]
pub(crate) struct PendingControlState {
    lock_vault_desired_gen: AtomicU64,
    lock_vault_applied_gen: AtomicU64,
    real_lock_executions: AtomicU64,
    lock_vault_last_error: std::sync::Mutex<Option<String>>,
    shutdown_requested: AtomicBool,
    actor_closed: AtomicBool,
}

impl PendingControlState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn request_lock_vault(&self) -> u64 {
        self.lock_vault_desired_gen
            .fetch_add(1, Ordering::AcqRel)
            .saturating_add(1)
    }

    pub(crate) fn desired_lock_gen(&self) -> u64 {
        self.lock_vault_desired_gen.load(Ordering::Acquire)
    }

    pub(crate) fn applied_lock_gen(&self) -> u64 {
        self.lock_vault_applied_gen.load(Ordering::Acquire)
    }

    pub(crate) fn mark_lock_applied(&self, applied_up_to: u64, executed_real_lock: bool) {
        if executed_real_lock {
            self.real_lock_executions.fetch_add(1, Ordering::AcqRel);
        }
        let mut cur = self.lock_vault_applied_gen.load(Ordering::Acquire);
        while applied_up_to > cur {
            match self.lock_vault_applied_gen.compare_exchange_weak(
                cur,
                applied_up_to,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => cur = observed,
            }
        }
    }

    pub(crate) fn set_lock_error(&self, err: Option<String>) {
        if let Ok(mut slot) = self.lock_vault_last_error.lock() {
            *slot = err;
        }
    }

    pub(crate) fn request_shutdown(&self) {
        self.shutdown_requested.store(true, Ordering::Release);
    }

    pub(crate) fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested.load(Ordering::Acquire)
    }

    pub(crate) fn mark_closed(&self) {
        self.actor_closed.store(true, Ordering::Release);
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.actor_closed.load(Ordering::Acquire)
    }

    pub(crate) fn snapshot(&self) -> VaultLockControlState {
        VaultLockControlState {
            desired_gen: self.desired_lock_gen(),
            applied_gen: self.applied_lock_gen(),
            real_lock_executions: self.real_lock_executions.load(Ordering::Acquire),
            last_error: self
                .lock_vault_last_error
                .lock()
                .ok()
                .and_then(|slot| slot.clone()),
            closed: self.is_closed(),
        }
    }
}

/// Coalesces rapid UI visibility transitions into a single lock-free generation-stamped state
/// so summoning or hiding the panel never blocks on the single-writer engine thread.
pub(crate) struct VisibilityCoalescer {
    pub(crate) desired_visible: AtomicBool,
    pub(crate) generation: AtomicU64,
    pub(crate) queued: AtomicBool,
}

impl VisibilityCoalescer {
    pub(crate) fn new(initial_visible: bool) -> Self {
        Self {
            desired_visible: AtomicBool::new(initial_visible),
            generation: AtomicU64::new(0),
            queued: AtomicBool::new(false),
        }
    }

    /// Records the latest desired visibility and returns `true` when the caller should enqueue
    /// one coalesced flush task onto the actor channel.
    pub(crate) fn record(&self, visible: bool) -> bool {
        self.desired_visible.store(visible, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.queued
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Drains the latest coalesced visibility state inside the single-writer engine loop.
    pub(crate) fn drain_into(&self, engine: &mut crate::CoreEngine) {
        loop {
            let gen_before = self.generation.load(Ordering::Acquire);
            let desired = self.desired_visible.load(Ordering::Acquire);
            if let Err(err) = engine.set_ui_visible(desired) {
                tracing::warn!(error = %err, desired, "CoreEngineActor coalesced set_ui_visible failed");
            }
            self.queued.store(false, Ordering::Release);
            if self.generation.load(Ordering::Acquire) == gen_before {
                break;
            }
            if self
                .queued
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                break;
            }
        }
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}
