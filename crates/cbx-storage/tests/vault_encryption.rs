//! Integration tests verifying `vault.db` envelope encryption at rest, in-memory temporary
//! storage (`PRAGMA temp_store = 2`), password-free row projections (`list_row_metas`),
//! on-demand secret loading (`get_secret_detail`), and trusted-device unlock persistence.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cbx_domain::{SecretStore, StorageError, VaultEntryDraft, VaultEntryId, VaultUnlockPolicy};
use cbx_storage::VaultStore;
use rand::Rng;
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct MemorySecretStore {
    trusted_dek: Mutex<Option<Vec<u8>>>,
}

impl MemorySecretStore {
    fn new() -> Self {
        Self {
            trusted_dek: Mutex::new(None),
        }
    }
}

impl SecretStore for MemorySecretStore {
    fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
        let mut buf = Zeroizing::new(vec![0u8; 32]);
        rand::rng().fill_bytes(&mut buf);
        Ok(buf)
    }

    fn save_vault_trusted_dek(&self, dek: &[u8]) -> Result<(), StorageError> {
        let mut guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::keyring("lock failed".to_owned()))?;
        *guard = Some(dek.to_vec());
        Ok(())
    }

    fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
        let guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::keyring("lock failed".to_owned()))?;
        Ok(guard.as_ref().map(|v| Zeroizing::new(v.clone())))
    }

    fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
        let mut guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::keyring("lock failed".to_owned()))?;
        *guard = None;
        Ok(())
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(name: &str) -> Result<Self, std::io::Error> {
        let path = std::env::temp_dir().join(format!(
            "cbx_vault_it_{name}_{}_{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn vault_encrypts_at_rest_enforces_memory_temp_store_and_projects_password_free_rows() -> TestResult
{
    let dir = TempDirGuard::new("envelope")?;
    let db_path = dir.path().join("vault.db");
    let store = VaultStore::new(db_path.clone());
    store.set_lock_config(VaultUnlockPolicy::OncePerSession, 10);

    let secret_user = "devops_root@internal.example";
    let secret_pass = "UltraSecretPass!9876";

    store.init_with_passphrase(b"correct-horse-battery", None)?;
    assert!(store.is_unlocked());
    assert_eq!(store.pragma_temp_store()?, 2);

    let entry_id = store.create_entry(
        &VaultEntryDraft::basic(
            "Production Bastion",
            secret_user,
            secret_pass,
            "SSH gateway",
            true,
        ),
        "shengchan",
        10_000,
    )?;

    // Verify password-free list_row_metas and on-demand get_secret_detail while unlocked.
    let metas = store.list_row_metas("shengchan")?;
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].id, entry_id);
    assert_eq!(metas[0].title, "Production Bastion");
    assert_eq!(metas[0].username, secret_user);
    assert!(metas[0].auto_submit);

    let secret_detail = store.get_secret_detail(entry_id)?;
    assert_eq!(secret_detail.id, entry_id);
    assert_eq!(secret_detail.username, secret_user);
    assert_eq!(secret_detail.password, secret_pass);
    assert_eq!(secret_detail.note, "SSH gateway");
    assert!(matches!(
        store.get_secret_detail(VaultEntryId(9_999)),
        Err(StorageError::NotFound(_))
    ));

    // Flush WAL and lock vault cleanly; queries must fail until unlocked again.
    store.checkpoint_wal_passive();
    store.lock();
    assert!(!store.is_unlocked());
    assert!(matches!(
        store.pragma_temp_store(),
        Err(StorageError::VaultLocked)
    ));
    assert!(matches!(
        store.list_row_metas(""),
        Err(StorageError::VaultLocked)
    ));
    assert!(matches!(
        store.get_secret_detail(entry_id),
        Err(StorageError::VaultLocked)
    ));

    // Raw encrypted vault.db & key envelope bytes must never contain plaintext secrets.
    for path in [&db_path, &db_path.with_extension("key.json")] {
        let raw = fs::read(path)?;
        assert!(
            !raw.windows(secret_user.len())
                .any(|w| w == secret_user.as_bytes())
        );
        assert!(
            !raw.windows(secret_pass.len())
                .any(|w| w == secret_pass.as_bytes())
        );
    }

    // Wrong passphrase must fail cleanly.
    assert!(store.unlock_with_passphrase(b"wrong-pass").is_err());

    // Correct passphrase unlocks and restores entry; passphrase rotation invalidates old key.
    store.unlock_with_passphrase(b"correct-horse-battery")?;
    assert_eq!(store.pragma_temp_store()?, 2);
    let fetched = store.get_secret_detail(entry_id)?;
    assert_eq!(fetched.username, secret_user);
    assert_eq!(fetched.password, secret_pass);

    store.change_passphrase(b"correct-horse-battery", b"rotated-pass-2026")?;
    store.lock();
    assert!(
        store
            .unlock_with_passphrase(b"correct-horse-battery")
            .is_err()
    );
    store.unlock_with_passphrase(b"rotated-pass-2026")?;
    assert_eq!(store.get_secret_detail(entry_id)?.password, secret_pass);

    Ok(())
}

#[test]
fn trusted_device_unlock_requires_initial_passphrase_and_persists_across_reopen() -> TestResult {
    let dir = TempDirGuard::new("trusted")?;
    let db_path = dir.path().join("vault.db");
    let keyring = MemorySecretStore::new();
    let store = VaultStore::new(db_path.clone());

    // Brand-new vault must never initialize without a master passphrase.
    assert!(matches!(
        store.unlock_trusted(&keyring),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.exists());

    // Initialize with mandatory master passphrase + trusted keyring DEK escrow.
    store.init_with_passphrase(b"mandatory-master-passphrase", Some(&keyring))?;
    assert!(store.has_passphrase_envelope());
    assert_eq!(store.pragma_temp_store()?, 2);
    let id = store.create_entry(
        &VaultEntryDraft::basic(
            "GitHub",
            "dev@clipboardx.io",
            "ghp_secret_value",
            "OSS repo",
            false,
        ),
        "github",
        20_000,
    )?;

    let reopened = VaultStore::new(db_path);
    reopened.set_lock_config(VaultUnlockPolicy::TrustedDeviceNoPrompt, 15);
    reopened.unlock_trusted(&keyring)?;
    let metas = reopened.list_row_metas("dev")?;
    assert_eq!(metas.len(), 1);
    assert_eq!(metas[0].id, id);
    assert_eq!(metas[0].title, "GitHub");
    assert!(!metas[0].auto_submit);

    let detail = reopened.get_secret_detail(id)?;
    assert_eq!(detail.password, "ghp_secret_value");

    // Even if the OS keyring cache is cleared, the master passphrase fallback always recovers the vault.
    reopened.lock();
    keyring.clear_vault_trusted_dek()?;
    assert!(matches!(
        reopened.unlock_trusted(&keyring),
        Err(StorageError::VaultLocked)
    ));
    reopened.set_lock_config(VaultUnlockPolicy::OncePerSession, 15);
    reopened.unlock_with_passphrase(b"mandatory-master-passphrase")?;
    assert_eq!(reopened.get_secret_detail(id)?.password, "ghp_secret_value");

    Ok(())
}

#[test]
fn trusted_dek_keyring_failure_keeps_vault_locked_without_clobbering_db() -> TestResult {
    struct DeniedTrustedDekStore;
    impl SecretStore for DeniedTrustedDekStore {
        fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
            Ok(Zeroizing::new(vec![0xCD; 32]))
        }
        fn save_vault_trusted_dek(&self, _dek: &[u8]) -> Result<(), StorageError> {
            Err(StorageError::keyring("unexpected write".to_owned()))
        }
        fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
            Err(StorageError::keyring("errSecAuthFailed".to_owned()))
        }
        fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
            Ok(())
        }
    }

    let dir = TempDirGuard::new("trusted_dek_denied")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    store.set_lock_config(VaultUnlockPolicy::TrustedDeviceNoPrompt, 15);
    let denied = DeniedTrustedDekStore;

    assert!(matches!(
        store.unlock_trusted(&denied),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.is_unlocked());
    assert!(!store.exists());

    store.init_with_passphrase(b"12345678", None)?;
    store.lock();
    assert!(matches!(
        store.unlock_trusted(&denied),
        Err(StorageError::Keyring(_))
    ));
    assert!(!store.is_unlocked());
    store.unlock_with_passphrase(b"12345678")?;
    assert!(store.is_unlocked());
    Ok(())
}
