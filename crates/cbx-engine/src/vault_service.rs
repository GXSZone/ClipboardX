//! Encrypted account vault service orchestrating passphrase envelopes, trusted keyring caching,
//! structured failure classification, password-free row projections
//! (`VaultRowMeta`), and on-demand secret loading (`VaultSecretDetail`).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_domain::{
    ClipboardXError, SecretStore, StorageError, VaultEntry, VaultEntryDraft, VaultEntryId,
    VaultRowMeta, VaultSecretDetail, VaultUnlockPolicy,
};
use cbx_storage::VaultStore;

use cbx_content::pinyin_index::build_pinyin_index;
use zeroize::Zeroizing;

/// Orchestrates encrypted `vault.db` access, OS keyring trusted caching,
/// passphrase lifecycle, and pinyin-indexed credential search.
#[derive(Clone)]
pub struct VaultService {
    store: VaultStore,
    secret_store: Arc<dyn SecretStore>,
}

impl VaultService {
    pub fn new(store: VaultStore, secret_store: Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            secret_store,
        }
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
        self.try_unlock_cached()
    }

    /// Verifies the existing credential for an explicit trusted-policy change.
    pub(crate) fn try_unlock_cached(&self) -> Result<bool, ClipboardXError> {
        match self.store.unlock_trusted(&*self.secret_store) {
            Ok(()) => Ok(true),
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
            return Ok(());
        }
        let store_opt = cache_trusted.then_some(&*self.secret_store);
        self.store.init_with_passphrase(passphrase, store_opt)?;
        Ok(())
    }

    /// Resets an unrecoverable or key-mismatched vault database and envelope so it can be recreated.
    pub fn reset_vault(&self) -> Result<(), ClipboardXError> {
        self.store.reset_vault(&*self.secret_store)?;
        Ok(())
    }

    /// Unlocks an existing passphrase-sealed vault, optionally caching trusted DEK afterward.
    /// Rolls back the unlocked session if writing the trusted keyring cache fails so memory state
    /// and the published snapshot never diverge.
    pub fn unlock_with_passphrase(
        &self,
        passphrase: &[u8],
        cache_trusted: bool,
    ) -> Result<(), ClipboardXError> {
        self.store.unlock_with_passphrase(passphrase)?;
        if cache_trusted && let Err(err) = self.store.enable_trusted_cache(&*self.secret_store) {
            self.store.lock();
            return Err(err.into());
        }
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

    /// Restores the prior keyring entry if the policy update following a keyring mutation fails.
    pub(crate) fn with_trusted_cache_change<T>(
        &self,
        enable: bool,
        commit: impl FnOnce() -> Result<Option<T>, ClipboardXError>,
    ) -> Result<Option<T>, ClipboardXError> {
        let previous: Option<Zeroizing<Vec<u8>>> = self.secret_store.load_vault_trusted_dek()?;
        let changed = if enable {
            self.enable_trusted_while_unlocked()
        } else {
            self.clear_trusted_cache()
        };
        let result = changed.and_then(|()| {
            if self.secret_store.load_vault_trusted_dek()?.is_some() != enable {
                return Err(StorageError::keyring(
                    "trusted credential state did not match the keyring operation",
                )
                .into());
            }
            commit()
        });
        if !matches!(result, Ok(Some(_))) {
            let restored = match previous {
                Some(secret) => self.secret_store.save_vault_trusted_dek(&secret),
                None => self.secret_store.clear_vault_trusted_dek(),
            };
            if restored.is_err() {
                return Err(ClipboardXError::config(
                    "vault policy could not be saved and trusted credential state needs verification",
                ));
            }
        }
        result
    }

    pub fn change_passphrase(&self, current: &[u8], next: &[u8]) -> Result<(), ClipboardXError> {
        self.store.change_passphrase(current, next)?;
        Ok(())
    }

    pub fn attach_passphrase_while_unlocked(&self, next: &[u8]) -> Result<(), ClipboardXError> {
        self.store.attach_passphrase_while_unlocked(next)?;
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
    use std::sync::Mutex;

    use cbx_domain::VaultFailureKind;
    use zeroize::Zeroizing;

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
    fn vault_service_classifies_passphrase_errors_and_locks()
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
        let short_err = svc
            .init_with_passphrase(b"123", false)
            .err()
            .ok_or("expected short passphrase error")?;
        assert_eq!(
            VaultFailureKind::classify(&short_err),
            VaultFailureKind::PassphraseTooShort
        );
        svc.init_with_passphrase(b"pass-1234", false)?;
        assert!(svc.is_unlocked());
        svc.lock();
        assert!(!svc.is_unlocked());
        let wrong_err = svc
            .unlock_with_passphrase(b"wrong-pass", false)
            .err()
            .ok_or("expected wrong passphrase error")?;
        assert_eq!(
            VaultFailureKind::classify(&wrong_err),
            VaultFailureKind::WrongPassphrase
        );
        svc.unlock_with_passphrase(b"pass-1234", false)?;
        assert!(svc.is_unlocked());
        svc.reset_vault()?;
        assert!(!svc.is_unlocked());
        let _ = fs::remove_dir_all(dir);
        Ok(())
    }

    struct FailingWriteSecrets;

    impl SecretStore for FailingWriteSecrets {
        fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
            Ok(Zeroizing::new(vec![7u8; 32]))
        }

        fn save_vault_trusted_dek(&self, _dek: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::keyring(
                "simulated keyring write failure".to_owned(),
            ))
        }

        fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
            Ok(None)
        }

        fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
            Ok(())
        }
    }

    #[test]
    fn counterexample_unlock_with_passphrase_rolls_back_lock_when_trusted_cache_fails()
    -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!(
            "cbx_vault_unlock_rb_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&dir)?;
        let svc = VaultService::new(
            VaultStore::new(dir.join("vault.db")),
            Arc::new(FailingWriteSecrets),
        );
        svc.init_with_passphrase(b"pass-1234", false)?;
        svc.lock();
        assert!(!svc.is_unlocked());

        let err = svc.unlock_with_passphrase(b"pass-1234", true);
        assert!(err.is_err(), "keyring failure must propagate to caller");
        assert!(
            !svc.is_unlocked(),
            "vault session must lock back on trusted-cache error so DEK never escapes snapshot tracking"
        );
        let _ = fs::remove_dir_all(dir);
        Ok(())
    }
}
