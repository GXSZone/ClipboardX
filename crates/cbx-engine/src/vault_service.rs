//! Encrypted account vault service orchestrating passphrase envelopes, trusted keyring caching,
//! structured failure classification, cross-process DEK sync hooks, password-free row projections
//! (`VaultRowMeta`), and on-demand secret loading (`VaultSecretDetail`).

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::{
    ClipboardXError, SecretStore, StorageError, VaultEntry, VaultEntryDraft, VaultEntryId,
    VaultRowMeta, VaultSecretDetail, VaultUnlockPolicy,
};
use cbx_storage::VaultStore;
use zeroize::Zeroizing;

use cbx_content::pinyin_index::build_pinyin_index;

/// Structured classification for vault unlock, initialization, and passphrase-rotation failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultFailureKind {
    PassphraseTooShort,
    WrongPassphrase,
    KeyMismatch,
    Locked,
    Other(String),
}

impl VaultFailureKind {
    /// Classifies a [`ClipboardXError`] returned by [`VaultService`] without substring matching.
    pub fn classify(err: &ClipboardXError) -> Self {
        match err {
            ClipboardXError::Storage(StorageError::VaultPassphraseTooShort) => {
                Self::PassphraseTooShort
            }
            ClipboardXError::Storage(StorageError::InvalidMasterPassword) => Self::WrongPassphrase,
            ClipboardXError::Storage(StorageError::VaultKeyMismatch(_)) => Self::KeyMismatch,
            ClipboardXError::Storage(StorageError::VaultLocked) => Self::Locked,
            other => Self::Other(other.to_string()),
        }
    }
}

/// Callback invoked with the freshly unlocked 256-bit vault DEK for cross-process mirroring.
pub type VaultUnlockHook = Arc<dyn Fn(&[u8; 32]) + Send + Sync>;

/// Callback invoked when the local vault session transitions to locked or is reset.
pub type VaultLockHook = Arc<dyn Fn() + Send + Sync>;

/// Optional callbacks fired after local vault session transitions so a dual-process worker can
/// mirror its unlocked DEK and explicit lock events to the parent thin daemon without echoes.
#[derive(Clone)]
pub struct VaultSyncHooks {
    pub on_unlocked: VaultUnlockHook,
    pub on_locked: VaultLockHook,
}

/// Orchestrates encrypted `vault.db` access, OS keyring trusted caching,
/// passphrase lifecycle, and pinyin-indexed credential search.
#[derive(Clone)]
pub struct VaultService {
    store: VaultStore,
    secret_store: Arc<dyn SecretStore>,
    sync_hooks: Arc<Mutex<Option<VaultSyncHooks>>>,
}

impl VaultService {
    pub fn new(store: VaultStore, secret_store: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            secret_store,
            sync_hooks: Arc::new(Mutex::new(None)),
        }
    }

    /// Registers callbacks invoked after local unlock/passphrase-init and explicit lock/reset.
    pub fn set_session_sync_hooks(&self, hooks: Option<VaultSyncHooks>) {
        if let Ok(mut guard) = self.sync_hooks.lock() {
            *guard = hooks;
        }
    }

    fn emit_unlocked(&self) {
        let Some(hooks) = self.sync_hooks.lock().ok().and_then(|g| g.clone()) else {
            return;
        };
        if let Some(dek) = self.store.export_unlocked_dek() {
            (hooks.on_unlocked)(&dek);
        }
    }

    fn emit_locked(&self) {
        let Some(hooks) = self.sync_hooks.lock().ok().and_then(|g| g.clone()) else {
            return;
        };
        (hooks.on_locked)();
    }

    pub fn exists(&self) -> bool {
        self.store.exists()
    }

    pub fn has_passphrase_envelope(&self) -> bool {
        self.store.has_passphrase_envelope()
    }

    pub fn set_lock_config(&self, policy: VaultUnlockPolicy, timeout_minutes: u32) -> bool {
        self.store.set_lock_config(policy, timeout_minutes)
    }

    pub fn expire_if_timed_out(&self) -> bool {
        self.store.expire_if_timed_out()
    }

    pub fn is_unlocked(&self) -> bool {
        self.store.is_unlocked()
    }

    pub fn remaining_unlock_seconds(&self) -> Option<u64> {
        self.store.remaining_unlock_seconds()
    }

    /// Locks the vault and notifies registered session sync hooks.
    pub fn lock(&self) {
        self.store.lock();
        self.emit_locked();
    }

    /// Locks only this process's vault handle without echoing a lock event back to a parent daemon.
    pub fn lock_local_only(&self) {
        self.store.lock();
    }

    pub fn shrink_memory(&self) {
        self.store.shrink_memory();
    }

    pub fn checkpoint_wal_passive(&self) {
        self.store.checkpoint_wal_passive();
    }

    /// Attempts silent unlock of an already-initialized vault when policy is `TrustedDeviceNoPrompt`.
    /// Returns `Ok(true)` if unlocked silently, `Ok(false)` if uninitialized or a passphrase is required.
    pub fn try_unlock_trusted(&self, policy: VaultUnlockPolicy) -> Result<bool, ClipboardXError> {
        if policy != VaultUnlockPolicy::TrustedDeviceNoPrompt {
            return Ok(false);
        }
        match self.store.unlock_trusted(&*self.secret_store) {
            Ok(()) => {
                self.emit_unlocked();
                Ok(true)
            }
            Err(StorageError::VaultLocked) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Initializes a brand-new vault with a master passphrase, or seamlessly attaches a
    /// passphrase envelope to an existing trusted-keyring-only `vault.db` using its original DEK.
    pub fn init_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        if self.store.exists() && !self.store.has_passphrase_envelope() {
            self.store.attach_passphrase_via_trusted(
                passphrase,
                &*self.secret_store,
                cache_trusted,
            )?;
            self.emit_unlocked();
            return Ok(());
        }
        let store_opt = cache_trusted.then_some(&*self.secret_store);
        self.store.init_with_passphrase(passphrase, store_opt)?;
        self.emit_unlocked();
        Ok(())
    }

    /// Resets an unrecoverable or key-mismatched vault database and envelope so it can be recreated.
    pub fn reset_vault(&self) -> Result<(), ClipboardXError> {
        self.store.reset_vault(&*self.secret_store)?;
        self.emit_locked();
        Ok(())
    }

    /// Unlocks an existing passphrase-sealed vault, optionally caching trusted DEK afterward.
    pub fn unlock_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        self.store.unlock_with_passphrase(passphrase)?;
        if cache_trusted {
            self.store.enable_trusted_cache(&*self.secret_store)?;
        }
        self.emit_unlocked();
        Ok(())
    }

    /// Exports a zeroizing copy of the currently active in-memory DEK without renewing timeout.
    pub fn export_unlocked_dek(&self) -> Option<Zeroizing<[u8; 32]>> {
        self.store.export_unlocked_dek()
    }

    /// Registers lifecycle callbacks fired on explicit user vault activity or timeout expiration.
    pub fn set_session_lifecycle_hooks(
        &self,
        on_active_activity: Arc<dyn Fn() + Send + Sync>,
        on_timeout_expired: Arc<dyn Fn() + Send + Sync>,
    ) {
        self.store
            .set_session_lifecycle_hooks(on_active_activity, on_timeout_expired);
    }

    /// Restores an unlocked session directly from a zeroizing DEK handed over via daemon IPC,
    /// preserving `remaining_ttl_ms` so passive UI summons never extend idle expiration or echo.
    pub fn restore_unlocked_session_with_dek(
        &self,
        dek: Zeroizing<[u8; 32]>,
        remaining_ttl_ms: Option<u64>,
    ) -> Result<(), ClipboardXError> {
        self.store
            .restore_unlocked_session_with_dek(dek, remaining_ttl_ms)?;
        Ok(())
    }

    /// Enables trusted passwordless unlock for an already unlocked vault session.
    pub fn enable_trusted_while_unlocked(&self) -> Result<(), ClipboardXError> {
        self.store.enable_trusted_cache(&*self.secret_store)?;
        Ok(())
    }

    /// Clears trusted DEK from the OS keyring when switching back to passphrase prompt policies.
    pub fn clear_trusted_cache(&self) -> Result<(), ClipboardXError> {
        self.secret_store.clear_vault_trusted_dek()?;
        Ok(())
    }

    pub fn change_passphrase(&self, current: &[u8], next: &[u8]) -> Result<(), ClipboardXError> {
        self.store.change_passphrase(current, next)?;
        self.emit_unlocked();
        Ok(())
    }

    pub fn attach_passphrase_while_unlocked(&self, next: &[u8]) -> Result<(), ClipboardXError> {
        self.store.attach_passphrase_while_unlocked(next)?;
        self.emit_unlocked();
        Ok(())
    }

    /// Lists password-free vault row metadata inside the unlocked vault without selecting
    /// the `password` column, passively enforcing session timeout without extending expiration.
    pub fn list_row_metas(&self, query: &str) -> Result<Vec<VaultRowMeta>, ClipboardXError> {
        Ok(self.store.list_row_metas(query)?)
    }

    /// Fetches a single decrypted credential detail with zeroizing drop protection on demand
    /// for an explicit user action, enforcing session timeout and renewing idle expiration.
    pub fn get_secret_detail(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, ClipboardXError> {
        Ok(self.store.get_secret_detail(id)?)
    }

    /// Fetches a single decrypted credential detail passively for UI TOTP countdown rendering,
    /// enforcing session timeout strictly without extending idle expiration.
    pub fn get_secret_detail_passive(
        &self,
        id: VaultEntryId,
    ) -> Result<VaultSecretDetail, ClipboardXError> {
        Ok(self.store.get_secret_detail_passive(id)?)
    }

    pub fn export_all_entries(&self) -> Result<Vec<VaultEntry>, ClipboardXError> {
        Ok(self.store.export_all_entries()?)
    }

    pub fn create_entry(&self, draft: &VaultEntryDraft) -> Result<VaultEntryId, ClipboardXError> {
        let pinyin_idx = build_pinyin_index(&format!(
            "{} {} {}",
            draft.title, draft.login_url, draft.note
        ));
        Ok(self.store.create_entry(draft, &pinyin_idx, now_ms())?)
    }

    pub fn update_entry(
        &self,
        id: VaultEntryId,
        draft: &VaultEntryDraft,
    ) -> Result<(), ClipboardXError> {
        let pinyin_idx = build_pinyin_index(&format!(
            "{} {} {}",
            draft.title, draft.login_url, draft.note
        ));
        Ok(self.store.update_entry(id, draft, &pinyin_idx, now_ms())?)
    }

    pub fn toggle_auto_submit(&self, id: VaultEntryId) -> Result<bool, ClipboardXError> {
        Ok(self.store.toggle_auto_submit(id, now_ms())?)
    }

    pub fn delete_entry(&self, id: VaultEntryId) -> Result<(), ClipboardXError> {
        Ok(self.store.delete_entry(id)?)
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct MemSecrets(Mutex<Option<Vec<u8>>>);

    impl SecretStore for MemSecrets {
        fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
            Ok(Zeroizing::new(vec![0x55; 32]))
        }

        fn save_vault_trusted_dek(&self, dek: &[u8]) -> Result<(), StorageError> {
            *self
                .0
                .lock()
                .map_err(|_| StorageError::keyring("poisoned".to_owned()))? = Some(dek.to_vec());
            Ok(())
        }

        fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
            Ok(self
                .0
                .lock()
                .map_err(|_| StorageError::keyring("poisoned".to_owned()))?
                .clone()
                .map(Zeroizing::new))
        }

        fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
            *self
                .0
                .lock()
                .map_err(|_| StorageError::keyring("poisoned".to_owned()))? = None;
            Ok(())
        }
    }

    #[test]
    fn vault_service_classifies_errors_and_fires_sync_hooks_without_echo()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "cbx_vault_svc_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;

        let svc = VaultService::new(
            VaultStore::new(dir.join("vault.db")),
            Arc::new(MemSecrets(Mutex::new(None))),
        );
        let unlocks = Arc::new(AtomicUsize::new(0));
        let locks = Arc::new(AtomicUsize::new(0));
        let u = Arc::clone(&unlocks);
        let l = Arc::clone(&locks);
        svc.set_session_sync_hooks(Some(VaultSyncHooks {
            on_unlocked: Arc::new(move |_| {
                u.fetch_add(1, Ordering::SeqCst);
            }),
            on_locked: Arc::new(move || {
                l.fetch_add(1, Ordering::SeqCst);
            }),
        }));

        let short_err = svc
            .init_with_passphrase(b"123", false)
            .err()
            .ok_or("expected short passphrase error")?;
        assert_eq!(
            VaultFailureKind::classify(&short_err),
            VaultFailureKind::PassphraseTooShort
        );

        svc.init_with_passphrase(b"pass-1234", false)?;
        assert_eq!(unlocks.load(Ordering::SeqCst), 1);
        let dek = svc.export_unlocked_dek().ok_or("expected exported DEK")?;

        svc.lock_local_only();
        assert_eq!(locks.load(Ordering::SeqCst), 0);

        svc.restore_unlocked_session_with_dek(dek, Some(60_000))?;
        assert_eq!(unlocks.load(Ordering::SeqCst), 1);

        svc.lock();
        assert_eq!(locks.load(Ordering::SeqCst), 1);

        let wrong_err = svc
            .unlock_with_passphrase(b"wrong-pass", false)
            .err()
            .ok_or("expected wrong passphrase error")?;
        assert_eq!(
            VaultFailureKind::classify(&wrong_err),
            VaultFailureKind::WrongPassphrase
        );

        svc.reset_vault()?;
        assert_eq!(locks.load(Ordering::SeqCst), 2);

        let _ = fs::remove_dir_all(dir);
        Ok(())
    }
}
