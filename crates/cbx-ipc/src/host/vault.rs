//! Vault unlock session.
use cbx_domain::{ClipboardXError, VaultFailureKind, VaultPassphraseChangePlan};

/// Unlocking, locking and resetting the vault session.
pub trait VaultSessionPort {
    /// Unlocks with the OS-keyring-trusted key when available; returns whether it unlocked.
    fn try_unlock_vault_trusted_session(&self) -> Result<bool, VaultFailureKind>;
    /// Locks the vault and forgets the session key without blocking on a busy engine queue.
    fn lock_vault_session(&self) -> Result<(), ClipboardXError>;
    /// Unlocks, or initializes a new vault, with `passphrase`.
    fn unlock_or_init_vault_with_passphrase(
        &self,
        passphrase: &[u8],
    ) -> Result<(), VaultFailureKind>;
    /// Deletes the vault and its key material.
    fn reset_vault_session(&self) -> Result<(), ClipboardXError>;
    /// Which passphrase operation applies to the current vault state.
    fn prepare_vault_passphrase_change(&self) -> VaultPassphraseChangePlan;
}
