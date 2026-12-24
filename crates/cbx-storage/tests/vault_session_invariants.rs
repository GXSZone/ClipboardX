//! Integration, counterexample, and property tests for `VaultStore` public contract invariants,
//! cross-process remaining-TTL restoration, lifecycle hooks, and Unicode/LIKE query semantics.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cbx_domain::{SecretStore, StorageError, VaultEntryDraft, VaultEntryId, VaultUnlockPolicy};
use cbx_storage::VaultStore;
use zeroize::Zeroizing;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Default)]
struct MemorySecretStore {
    trusted_dek: Mutex<Option<Vec<u8>>>,
}

impl SecretStore for MemorySecretStore {
    fn get_or_create_master_key(&self) -> Result<Zeroizing<Vec<u8>>, StorageError> {
        Ok(Zeroizing::new(vec![0xAB; 32]))
    }

    fn save_vault_trusted_dek(&self, dek: &[u8]) -> Result<(), StorageError> {
        let mut guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::keyring("memory secret mutex poisoned".to_owned()))?;
        *guard = Some(dek.to_vec());
        Ok(())
    }

    fn load_vault_trusted_dek(&self) -> Result<Option<Zeroizing<Vec<u8>>>, StorageError> {
        let guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::keyring("memory secret mutex poisoned".to_owned()))?;
        Ok(guard.clone().map(Zeroizing::new))
    }

    fn clear_vault_trusted_dek(&self) -> Result<(), StorageError> {
        let mut guard = self
            .trusted_dek
            .lock()
            .map_err(|_| StorageError::keyring("memory secret mutex poisoned".to_owned()))?;
        *guard = None;
        Ok(())
    }
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "cbx_vault_it_{label}_{}_{}",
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
fn unlock_trusted_refuses_to_create_passphrase_free_bare_vault() -> TestResult {
    let dir = TempDirGuard::new("no_bare_vault")?;
    let store = VaultStore::new(dir.path().join("vault.db"));
    let secrets = MemorySecretStore::default();

    assert!(matches!(
        store.unlock_trusted(&secrets),
        Err(StorageError::VaultLocked)
    ));
    assert!(!store.exists());
    assert!(!store.has_passphrase_envelope());
    assert!(secrets.load_vault_trusted_dek()?.is_none());
    Ok(())
}

#[test]
fn row_metas_like_escaping_and_unicode_search_preserve_semantics() -> TestResult {
    let dir = TempDirGuard::new("like_escape_and_row_metas")?;
    let db_path = dir.path().join("vault.db");
    let envelope_path = db_path.with_extension("key.json");
    let store = VaultStore::new(db_path);
    store.set_lock_config(VaultUnlockPolicy::OncePerSession, 10);

    store.init_with_passphrase(b"pass-secure-1", None)?;
    assert!(envelope_path.exists());
    assert_eq!(store.pragma_temp_store()?, 2);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&envelope_path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let mut last_id = VaultEntryId(0);
    for (idx, (title, user, note)) in [
        ("100% Discount", "u1", "promo"),
        ("my_secret_vault", "u2", "underscore"),
        ("corp\\admin", "u3", "backslash"),
        ("ordinary entry", "u4", "plain"),
        ("Привет Пароль", "u5", "cyrillic"),
    ]
    .into_iter()
    .enumerate()
    {
        last_id = store.create_entry(
            &VaultEntryDraft::basic(title, user, format!("pw-{idx}"), note, idx % 2 == 0),
            "",
            1_000 + idx as i64,
        )?;
    }

    assert_eq!(store.list_row_metas("%")?.len(), 1);
    assert_eq!(store.list_row_metas("_")?.len(), 1);
    assert_eq!(store.list_row_metas("\\")?.len(), 1);
    assert_eq!(store.list_row_metas("привет")?.len(), 1);
    assert_eq!(store.get_secret_detail(last_id)?.password, "pw-4");
    assert!(matches!(
        store.get_secret_detail(VaultEntryId(99_999)),
        Err(StorageError::NotFound(_))
    ));
    Ok(())
}
