//! Generation-guarded vault authentication and initialization execution on [`CoreEngineActor`].
//!
//! Captures the active lock generation, dataset epoch, and vault epoch at request acceptance time
//! and enforces sequential-consistency linearization checks before work starts, after credential
//! verification/persistence, and immediately after snapshot publication so no queued, in-flight,
//! or late-completing unlock/initialization task can ever reopen a vault after a newer lock
//! request, reset, dataset switch, or shutdown.

use std::sync::Arc;
use std::sync::atomic::{Ordering, fence};

use cbx_domain::{
    ClipboardXError, DatasetEpoch, StorageError, VaultEpoch, VaultLockReason,
    VaultTrustedUnlockOrigin,
};
use crossbeam_channel::{Receiver, bounded};
use zeroize::Zeroizing;

use crate::actor::{CoreEngine, CoreEngineActor, actor_closed_error};
use crate::actor_queue::{
    ControlCommand, EngineTaskClass, PendingControlState, VaultLockControlState, VaultLockReceipt,
    WorkEnvelope,
};
use crate::snapshot::SnapshotRevocationGate;

/// Structured outcome of a generation-guarded vault unlock or initialization request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultAuthOutcome {
    /// Request remained valid across acceptance, execution, and snapshot publication; the vault
    /// session is unlocked under the returned epochs.
    Unlocked {
        vault_epoch: VaultEpoch,
        dataset_epoch: DatasetEpoch,
    },
    /// Trusted unlock policy was disabled, vault was not yet initialized, or no trusted DEK was
    /// available; the vault remains locked without error.
    NotUnlocked,
    /// A newer lock request, vault reset, dataset epoch transition, or shutdown invalidated this
    /// request. The vault session and published snapshot remain strictly locked.
    ///
    /// When `persisted_init` is `true`, an initialization request had already durably written the
    /// encrypted vault database before the superseding lock arrived, and its in-memory session key
    /// was immediately zeroized without opening the session.
    SupersededByLock { persisted_init: bool },
}

/// Deterministic lifecycle checkpoints inside generation-guarded vault authentication used by
/// controlled concurrency tests to inject locks at exact interleaving points without sleeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultAuthStage {
    /// Fired after dequeuing and passing the initial ticket check, right before credential
    /// verification or keyring access begins.
    BeforeAuthWork,
    /// Fired immediately after credential verification or vault initialization completes on the
    /// engine thread and before publishing the unlocked snapshot.
    AfterAuthBeforePublish,
    /// Fired after publishing the unlocked snapshot and before sending the reply back to the
    /// caller.
    AfterPublishBeforeReply,
}

/// Optional deterministic stage hook invoked during guarded vault auth execution.
pub type VaultAuthStageHook = Arc<dyn Fn(VaultAuthStage) + Send + Sync>;

/// Immutable authorization ticket captured at the exact moment a vault unlock or initialization
/// request is accepted by [`CoreEngineActor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultAuthTicket {
    pub accepted_lock_gen: u64,
    pub accepted_dataset_epoch: DatasetEpoch,
    pub accepted_vault_epoch: VaultEpoch,
}

#[derive(Clone, Copy)]
enum VaultAuthOpKind {
    TrustedUnlock(VaultTrustedUnlockOrigin),
    PassphraseUnlock,
    PassphraseInit,
}

fn is_ticket_valid(
    ticket: VaultAuthTicket,
    control_state: &PendingControlState,
    gate: &SnapshotRevocationGate,
) -> bool {
    fence(Ordering::SeqCst);
    if control_state.is_shutdown_requested() || control_state.is_closed() {
        return false;
    }
    if control_state.desired_lock_gen() != ticket.accepted_lock_gen {
        return false;
    }
    let live = gate.current_epochs();
    live.dataset == ticket.accepted_dataset_epoch && live.vault == ticket.accepted_vault_epoch
}

struct GuardedAuthRequest<'a> {
    ticket: VaultAuthTicket,
    control_state: &'a PendingControlState,
    gate: &'a SnapshotRevocationGate,
    stage_hook: Option<&'a VaultAuthStageHook>,
    op_kind: VaultAuthOpKind,
    passphrase: Option<Zeroizing<Vec<u8>>>,
    cache_trusted: bool,
}

fn execute_guarded_vault_auth(
    engine: &mut CoreEngine,
    req: GuardedAuthRequest<'_>,
) -> Result<VaultAuthOutcome, ClipboardXError> {
    let GuardedAuthRequest {
        ticket,
        control_state,
        gate,
        stage_hook,
        op_kind,
        passphrase,
        cache_trusted,
    } = req;
    let fire_hook = |stage: VaultAuthStage| {
        if let Some(hook) = stage_hook {
            hook(stage);
        }
    };

    // 1. Pre-execution check: suppress passive auto-unlock under restricted lock reasons and drop
    //    superseded requests before touching keyring, KDF, or disk.
    if matches!(
        op_kind,
        VaultAuthOpKind::TrustedUnlock(VaultTrustedUnlockOrigin::AutoRefresh)
    ) && !control_state.allows_auto_trusted_unlock()
    {
        return Ok(VaultAuthOutcome::NotUnlocked);
    }

    if !is_ticket_valid(ticket, control_state, gate) {
        drop(passphrase);
        engine.force_lock_vault_session();
        return Ok(VaultAuthOutcome::SupersededByLock {
            persisted_init: false,
        });
    }

    fire_hook(VaultAuthStage::BeforeAuthWork);

    if matches!(
        op_kind,
        VaultAuthOpKind::TrustedUnlock(VaultTrustedUnlockOrigin::AutoRefresh)
    ) && !control_state.allows_auto_trusted_unlock()
    {
        return Ok(VaultAuthOutcome::NotUnlocked);
    }

    if !is_ticket_valid(ticket, control_state, gate) {
        drop(passphrase);
        engine.force_lock_vault_session();
        return Ok(VaultAuthOutcome::SupersededByLock {
            persisted_init: false,
        });
    }

    // 2. Execute the underlying vault operation without publishing the unlocked snapshot yet.
    let mut persisted_init = false;
    let unlocked = match op_kind {
        VaultAuthOpKind::TrustedUnlock(_) => engine.try_unlock_vault_trusted_raw()?,
        VaultAuthOpKind::PassphraseUnlock => {
            let secret = passphrase.unwrap_or_else(|| Zeroizing::new(Vec::new()));
            let res = engine.unlock_vault_with_passphrase_raw(&secret, cache_trusted);
            drop(secret);
            res?;
            true
        }
        VaultAuthOpKind::PassphraseInit => {
            let secret = passphrase.unwrap_or_else(|| Zeroizing::new(Vec::new()));
            let res = engine.init_vault_with_passphrase_raw(&secret, cache_trusted);
            drop(secret);
            res?;
            persisted_init = true;
            true
        }
    };

    // 3. Post-work / pre-publish check: if a lock or dataset switch arrived during KDF or keyring
    //    access, zeroize the DEK immediately and never expose an unlocked snapshot.
    fire_hook(VaultAuthStage::AfterAuthBeforePublish);

    if !is_ticket_valid(ticket, control_state, gate) {
        engine.force_lock_vault_session();
        return Ok(VaultAuthOutcome::SupersededByLock { persisted_init });
    }

    if !unlocked {
        engine.publish_vault_state_snapshot()?;
        return Ok(VaultAuthOutcome::NotUnlocked);
    }

    // 4. Advance VaultEpoch for this newly opened session, publish the unlocked snapshot, then
    //    perform SeqCst linearization re-checks so any concurrent lock immediately rolls back.
    let unlocked_vault_epoch = gate.bump_vault_epoch();
    let published_ticket = VaultAuthTicket {
        accepted_vault_epoch: unlocked_vault_epoch,
        ..ticket
    };
    engine.publish_vault_state_snapshot()?;

    if !is_ticket_valid(published_ticket, control_state, gate) {
        engine.force_lock_vault_session();
        return Ok(VaultAuthOutcome::SupersededByLock { persisted_init });
    }

    fire_hook(VaultAuthStage::AfterPublishBeforeReply);

    if !is_ticket_valid(published_ticket, control_state, gate) {
        engine.force_lock_vault_session();
        return Ok(VaultAuthOutcome::SupersededByLock { persisted_init });
    }

    // Only clear a prior manual/timeout/sleep lock suppression after this unlock has been
    // durably published and linearized against all concurrent lock requests.
    control_state.set_lock_reason(VaultLockReason::InitialEntry);

    Ok(VaultAuthOutcome::Unlocked {
        vault_epoch: unlocked_vault_epoch,
        dataset_epoch: ticket.accepted_dataset_epoch,
    })
}

impl CoreEngineActor {
    /// Captures the current monotonic lock generation, dataset epoch, and vault epoch at request
    /// acceptance time.
    pub fn capture_vault_auth_ticket(&self) -> VaultAuthTicket {
        fence(Ordering::SeqCst);
        let epochs = self.snapshot.gate().current_epochs();
        let accepted_lock_gen = self.control_state.desired_lock_gen();
        VaultAuthTicket {
            accepted_lock_gen,
            accepted_dataset_epoch: epochs.dataset,
            accepted_vault_epoch: epochs.vault,
        }
    }

    /// Installs or clears a deterministic stage hook for guarded vault auth interleaving tests.
    pub fn set_vault_auth_stage_hook(&self, hook: Option<VaultAuthStageHook>) {
        if let Ok(mut slot) = self.vault_auth_hook.lock() {
            *slot = hook;
        }
    }

    fn enqueue_guarded_vault_auth(
        &self,
        op_kind: VaultAuthOpKind,
        passphrase: Option<Zeroizing<Vec<u8>>>,
        cache_trusted: bool,
    ) -> Result<Receiver<Result<VaultAuthOutcome, ClipboardXError>>, ClipboardXError> {
        let ticket = self.capture_vault_auth_ticket();
        let (reply_tx, reply_rx) = bounded(1);
        let control_state = Arc::clone(&self.control_state);
        let gate = Arc::clone(self.snapshot.gate());
        let stage_hook = self.vault_auth_hook.lock().ok().and_then(|s| s.clone());
        let secret_bytes = passphrase.as_ref().map_or(0, |s| s.len());
        let estimated_bytes = secret_bytes.saturating_add(512);
        let cancel_gen = self.accounting.current_cancel_generation();

        let envelope = WorkEnvelope {
            class: EngineTaskClass::InteractiveWrite,
            estimated_bytes,
            cancel_gen,
            task: Box::new(move |engine| {
                let res = execute_guarded_vault_auth(
                    engine,
                    GuardedAuthRequest {
                        ticket,
                        control_state: &control_state,
                        gate: &gate,
                        stage_hook: stage_hook.as_ref(),
                        op_kind,
                        passphrase,
                        cache_trusted,
                    },
                );
                if reply_tx.send(res).is_err() {
                    tracing::debug!("vault auth caller dropped before receiving guarded outcome");
                }
            }),
        };

        self.accounting
            .try_enqueue(&self.work_tx, envelope)
            .map_err(crate::actor::enqueue_reject_to_error)?;
        Ok(reply_rx)
    }

    /// Immediately revokes vault read authorization via `VaultEpoch` bump and records a
    /// coalesced manual lock-vault request without ever blocking on a saturated control channel.
    pub fn lock_vault_with_receipt(&self) -> VaultLockReceipt {
        self.lock_vault_with_reason_receipt(VaultLockReason::ManualUserLock)
    }

    /// Immediately revokes vault read authorization via `VaultEpoch` bump, stamps the authoritative
    /// [`VaultLockReason`], and records a coalesced lock-vault request without ever blocking on a
    /// saturated control channel.
    pub fn lock_vault_with_reason_receipt(&self, reason: VaultLockReason) -> VaultLockReceipt {
        // Always stamp lock reason and revoke read authorization first so stale readers and
        // passive refreshes are blocked immediately even while the actor is busy or shutting down.
        self.control_state.set_lock_reason(reason);
        self.snapshot.gate().bump_vault_epoch();
        fence(Ordering::SeqCst);
        if self.control_state.is_closed() {
            return VaultLockReceipt::Closed {
                reason: actor_closed_error().to_string(),
            };
        }
        let request_gen = self.control_state.request_lock_vault_with_reason(reason);
        match self.control_tx.try_send(ControlCommand::LockVault) {
            Ok(()) => {
                if self.control_state.is_closed()
                    && self.control_state.applied_lock_gen() < request_gen
                {
                    VaultLockReceipt::Closed {
                        reason: actor_closed_error().to_string(),
                    }
                } else {
                    VaultLockReceipt::Accepted {
                        request_gen,
                        control_wakeup_queued: true,
                    }
                }
            }
            Err(crossbeam_channel::TrySendError::Full(_)) => {
                if self.control_state.is_closed()
                    && self.control_state.applied_lock_gen() < request_gen
                {
                    VaultLockReceipt::Closed {
                        reason: actor_closed_error().to_string(),
                    }
                } else {
                    VaultLockReceipt::Accepted {
                        request_gen,
                        control_wakeup_queued: false,
                    }
                }
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                self.control_state.mark_closed();
                VaultLockReceipt::Closed {
                    reason: actor_closed_error().to_string(),
                }
            }
        }
    }

    /// Returns a lock-free snapshot of desired vs applied vault-lock generations, execution
    /// count, last error, and actor-closed status without sending any new control message.
    pub fn lock_vault_state(&self) -> VaultLockControlState {
        self.control_state.snapshot()
    }

    pub fn lock_vault(&self) -> Result<(), ClipboardXError> {
        self.lock_vault_with_reason(VaultLockReason::ManualUserLock)
    }

    pub fn lock_vault_with_reason(&self, reason: VaultLockReason) -> Result<(), ClipboardXError> {
        match self.lock_vault_with_reason_receipt(reason) {
            VaultLockReceipt::Accepted { .. } => Ok(()),
            VaultLockReceipt::Closed { .. } => Err(actor_closed_error()),
        }
    }

    /// Returns the authoritative current lock reason recorded on this actor.
    pub fn vault_lock_reason(&self) -> VaultLockReason {
        self.control_state.lock_reason()
    }

    /// Returns `true` only when passive UI refreshes may attempt silent trusted-device unlock.
    pub fn allows_auto_trusted_unlock(&self) -> bool {
        self.control_state.allows_auto_trusted_unlock()
    }

    pub fn reset_vault(&self) -> Result<(), ClipboardXError> {
        let _gen = self
            .control_state
            .request_lock_vault_with_reason(VaultLockReason::VaultReset);
        self.exec(CoreEngine::reset_vault)
    }

    pub fn change_vault_passphrase(
        &self,
        current: &[u8],
        next: &[u8],
    ) -> Result<(), ClipboardXError> {
        let cur = Zeroizing::new(current.to_vec());
        let nxt = Zeroizing::new(next.to_vec());
        self.exec(move |e| e.change_vault_passphrase(&cur, &nxt))
    }

    pub fn attach_vault_passphrase_while_unlocked(
        &self,
        next: &[u8],
    ) -> Result<(), ClipboardXError> {
        let nxt = Zeroizing::new(next.to_vec());
        self.exec(move |e| e.attach_vault_passphrase_while_unlocked(&nxt))
    }

    pub fn enable_vault_trusted_while_unlocked(&self) -> Result<(), ClipboardXError> {
        self.exec(CoreEngine::enable_vault_trusted_while_unlocked)
    }

    pub fn clear_vault_trusted_cache(&self) -> Result<(), ClipboardXError> {
        self.exec(CoreEngine::clear_vault_trusted_cache)
    }

    pub fn expire_vault_if_timed_out(&self) -> Result<bool, ClipboardXError> {
        let control_state = Arc::clone(&self.control_state);
        self.exec(move |engine| {
            let expired = engine.expire_vault_if_timed_out()?;
            if expired {
                let _gen =
                    control_state.request_lock_vault_with_reason(VaultLockReason::IdleTimeout);
            }
            Ok(expired)
        })
    }

    /// Non-blocking submission of a generation-guarded trusted-device unlock attempt tagged with
    /// its trigger `origin`.
    pub fn submit_try_unlock_vault_trusted(
        &self,
        origin: VaultTrustedUnlockOrigin,
    ) -> Result<Receiver<Result<VaultAuthOutcome, ClipboardXError>>, ClipboardXError> {
        if origin == VaultTrustedUnlockOrigin::AutoRefresh
            && !self.control_state.allows_auto_trusted_unlock()
        {
            let (tx, rx) = bounded(1);
            if tx.send(Ok(VaultAuthOutcome::NotUnlocked)).is_err() {
                tracing::debug!("suppressed trusted unlock receiver dropped immediately");
            }
            return Ok(rx);
        }
        self.enqueue_guarded_vault_auth(VaultAuthOpKind::TrustedUnlock(origin), None, false)
    }

    /// Non-blocking submission of a generation-guarded passphrase unlock request.
    pub fn submit_unlock_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<Receiver<Result<VaultAuthOutcome, ClipboardXError>>, ClipboardXError> {
        let secret = Zeroizing::new(passphrase.to_vec());
        self.enqueue_guarded_vault_auth(
            VaultAuthOpKind::PassphraseUnlock,
            Some(secret),
            cache_trusted,
        )
    }

    /// Non-blocking submission of a generation-guarded vault initialization request.
    pub fn submit_init_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<Receiver<Result<VaultAuthOutcome, ClipboardXError>>, ClipboardXError> {
        let secret = Zeroizing::new(passphrase.to_vec());
        self.enqueue_guarded_vault_auth(
            VaultAuthOpKind::PassphraseInit,
            Some(secret),
            cache_trusted,
        )
    }

    /// Executes a generation-guarded trusted-device unlock and returns its explicit outcome.
    pub fn try_unlock_vault_trusted_checked(
        &self,
        origin: VaultTrustedUnlockOrigin,
    ) -> Result<VaultAuthOutcome, ClipboardXError> {
        let rx = self.submit_try_unlock_vault_trusted(origin)?;
        rx.recv()
            .unwrap_or_else(|_| Err(crate::actor::actor_closed_error()))
    }

    /// Executes a generation-guarded passphrase unlock and returns its explicit outcome.
    pub fn unlock_vault_with_passphrase_checked(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<VaultAuthOutcome, ClipboardXError> {
        let rx = self.submit_unlock_vault_with_passphrase(passphrase, cache_trusted)?;
        rx.recv()
            .unwrap_or_else(|_| Err(crate::actor::actor_closed_error()))
    }

    /// Executes a generation-guarded vault initialization and returns its explicit outcome,
    /// distinguishing durable initialization followed by a superseding lock from an open session.
    pub fn init_vault_with_passphrase_checked(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<VaultAuthOutcome, ClipboardXError> {
        let rx = self.submit_init_vault_with_passphrase(passphrase, cache_trusted)?;
        rx.recv()
            .unwrap_or_else(|_| Err(crate::actor::actor_closed_error()))
    }

    /// Generation-guarded silent trusted unlock; returns `Ok(false)` if suppressed or superseded.
    pub fn try_unlock_vault_trusted(&self) -> Result<bool, ClipboardXError> {
        match self.try_unlock_vault_trusted_checked(VaultTrustedUnlockOrigin::AutoRefresh)? {
            VaultAuthOutcome::Unlocked { .. } => Ok(true),
            VaultAuthOutcome::NotUnlocked | VaultAuthOutcome::SupersededByLock { .. } => Ok(false),
        }
    }

    /// Generation-guarded vault initialization; returns `Err(VaultLocked)` if superseded by a lock
    /// (keeping any already-persisted vault closed rather than leaving an unlocked session).
    pub fn init_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        match self.init_vault_with_passphrase_checked(passphrase, cache_trusted)? {
            VaultAuthOutcome::Unlocked { .. } => Ok(()),
            VaultAuthOutcome::NotUnlocked | VaultAuthOutcome::SupersededByLock { .. } => {
                Err(ClipboardXError::Storage(StorageError::VaultLocked))
            }
        }
    }

    /// Generation-guarded passphrase unlock; returns `Err(VaultLocked)` if superseded by a newer
    /// lock, reset, or dataset switch.
    pub fn unlock_vault_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        match self.unlock_vault_with_passphrase_checked(passphrase, cache_trusted)? {
            VaultAuthOutcome::Unlocked { .. } => Ok(()),
            VaultAuthOutcome::NotUnlocked | VaultAuthOutcome::SupersededByLock { .. } => {
                Err(ClipboardXError::Storage(StorageError::VaultLocked))
            }
        }
    }
}
