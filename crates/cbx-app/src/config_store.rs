//! Backward-compatible data directory, `config.toml` persistence, master key resolution,
//! and HKDF-SHA256 subkey derivation for existing `history.db`, `vault.db`, and `blobs/`.

use std::fs;
use std::path::{Path, PathBuf};

use cbx_model::{AppConfig, SecretStorePolicy, StorageError};
use cbx_plat_system::SystemPlatformBackend;
use hkdf::Hkdf;
use rand::RngExt;
use sha2::Sha256;
use zeroize::Zeroizing;

const KEYRING_SERVICE: &str = "io.clipboardx.app";
const MASTER_KEY_ACCOUNT: &str = "master_key_v1";
const MASTER_KEY_FILE: &str = ".master.key";
const MASTER_KEY_LEN: usize = 32;

/// Derived encryption keys matching the historical ClipboardX HKDF-SHA256 salt and info strings.
pub struct DerivedStorageKeys {
    pub db_key_hex: Zeroizing<String>,
    pub blob_key: Zeroizing<[u8; 32]>,
}

impl DerivedStorageKeys {
    pub fn derive_from_master(master_key: &[u8]) -> Result<Self, StorageError> {
        let hk = Hkdf::<Sha256>::new(Some(b"clipboardx.hkdf.salt.v1"), master_key);

        let mut db_raw = Zeroizing::new([0u8; 32]);
        hk.expand(b"clipboardx.db.key.v1", db_raw.as_mut())
            .map_err(|err| StorageError::Crypto(format!("HKDF db key expand failed: {err}")))?;

        let mut blob_key = Zeroizing::new([0u8; 32]);
        hk.expand(b"clipboardx.blob.key.v1", blob_key.as_mut())
            .map_err(|err| StorageError::Crypto(format!("HKDF blob key expand failed: {err}")))?;

        Ok(Self {
            db_key_hex: Zeroizing::new(hex::encode(*db_raw)),
            blob_key,
        })
    }
}

/// Resolves the application data directory matching legacy ClipboardX paths across all OSes
/// without introducing platform-specific `cfg(target_os)` branches in the application layer.
pub fn resolve_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("CLIPBOARDX_DATA_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("ClipboardX");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Local")
            .join("ClipboardX");
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("clipboardx");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let home_path = PathBuf::from(home);
        let mac_app_support = home_path.join("Library").join("Application Support");
        if mac_app_support.exists() {
            return mac_app_support.join("ClipboardX");
        }
        return home_path.join(".local").join("share").join("clipboardx");
    }
    std::env::temp_dir().join("ClipboardX")
}

/// Loads `config.toml` from `data_dir`, backing up corrupt files to `config.toml.corrupt.<ts>.bak`
/// before falling back cleanly to defaults.
pub fn load_config(data_dir: &Path) -> AppConfig {
    let path = data_dir.join("config.toml");
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    let mut cfg: AppConfig = match toml::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let backup = data_dir.join(format!("config.toml.corrupt.{ts}.bak"));
            let _ = fs::copy(&path, &backup);
            tracing::warn!(
                error = %err,
                backup = %backup.display(),
                "config.toml corrupt; backed up and fell back to defaults"
            );
            AppConfig::default()
        }
    };
    cfg.ui_scale_percent = cfg.ui_scale_percent.clamp(100, 140);
    cfg
}

/// Atomically persists `config.toml` inside `data_dir` with `sync_all`.
pub fn save_config(data_dir: &Path, config: &AppConfig) -> std::io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join("config.toml");
    let tmp = data_dir.join(format!("config.{}.tmp", std::process::id()));
    let encoded = toml::to_string_pretty(config)
        .map_err(|err| std::io::Error::other(format!("serialize config.toml failed: {err}")))?;
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(encoded.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, &path)
}

fn decode_master_key_bytes(raw: Zeroizing<Vec<u8>>) -> Option<Zeroizing<Vec<u8>>> {
    if raw.len() == MASTER_KEY_LEN {
        return Some(raw);
    }
    if let Ok(text) = std::str::from_utf8(&raw) {
        let trimmed = text.trim();
        if trimmed.len() == MASTER_KEY_LEN * 2
            && let Ok(decoded) = hex::decode(trimmed)
            && decoded.len() == MASTER_KEY_LEN
        {
            return Some(Zeroizing::new(decoded));
        }
    }
    None
}

fn generate_master_key() -> Zeroizing<Vec<u8>> {
    let mut key = Zeroizing::new(vec![0u8; MASTER_KEY_LEN]);
    rand::rng().fill(key.as_mut_slice());
    key
}

fn write_local_master_key_atomic(key_path: &Path, key: &[u8]) -> Result<(), StorageError> {
    use std::io::Write;
    let parent = key_path
        .parent()
        .ok_or_else(|| StorageError::Keyring("invalid .master.key path".to_owned()))?;
    fs::create_dir_all(parent)
        .map_err(|err| StorageError::Keyring(format!("create data_dir failed: {err}")))?;
    let tmp = parent.join(format!(".master.key.{}.tmp", std::process::id()));

    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|err| StorageError::Keyring(format!("create .master.key tmp failed: {err}")))?
    };
    #[cfg(not(unix))]
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)
        .map_err(|err| StorageError::Keyring(format!("create .master.key tmp failed: {err}")))?;

    file.write_all(key)
        .and_then(|_| file.sync_all())
        .map_err(|err| {
            let _ = fs::remove_file(&tmp);
            StorageError::Keyring(format!("write .master.key failed: {err}"))
        })?;
    drop(file);
    fs::rename(&tmp, key_path).map_err(|err| {
        let _ = fs::remove_file(&tmp);
        StorageError::Keyring(format!("promote .master.key failed: {err}"))
    })
}

fn has_existing_encrypted_store(data_dir: &Path) -> bool {
    data_dir.join("history.db").exists() || data_dir.join("vault.db").exists()
}

fn load_or_create_local_key(data_dir: &Path) -> Result<Zeroizing<Vec<u8>>, StorageError> {
    fs::create_dir_all(data_dir)
        .map_err(|err| StorageError::Keyring(format!("create data_dir failed: {err}")))?;
    let key_path = data_dir.join(MASTER_KEY_FILE);
    if key_path.exists() {
        let raw = Zeroizing::new(
            fs::read(&key_path)
                .map_err(|err| StorageError::Keyring(format!("read .master.key failed: {err}")))?,
        );
        return decode_master_key_bytes(raw).ok_or_else(|| {
            StorageError::Keyring(format!(
                "refusing to overwrite corrupt master key at {}",
                key_path.display()
            ))
        });
    }
    if has_existing_encrypted_store(data_dir) {
        return Err(StorageError::Keyring(format!(
            "existing encrypted database detected in {} without master key; refusing to overwrite",
            data_dir.display()
        )));
    }
    let key = generate_master_key();
    write_local_master_key_atomic(&key_path, key.as_slice())?;
    Ok(key)
}

/// Resolves or creates the 32-byte master key using the platform secret store policy.
/// Strictly fail-closed: never generates a new key to overwrite an existing/unavailable keyring
/// or an existing encrypted database.
pub fn resolve_master_key(
    data_dir: &Path,
    system: &dyn SystemPlatformBackend,
    isolated_local: bool,
) -> Result<Zeroizing<Vec<u8>>, StorageError> {
    if isolated_local {
        return load_or_create_local_key(data_dir);
    }
    match system.probe_secret_policy() {
        SecretStorePolicy::OsKeyring => {
            match system.read_keyring_secret(KEYRING_SERVICE, MASTER_KEY_ACCOUNT) {
                Ok(Some(existing)) => decode_master_key_bytes(existing).ok_or_else(|| {
                    StorageError::Keyring(
                        "OS keyring master key is corrupt; refusing to overwrite".to_owned(),
                    )
                }),
                Ok(None) => {
                    let key_path = data_dir.join(MASTER_KEY_FILE);
                    if key_path.exists() {
                        return load_or_create_local_key(data_dir);
                    }
                    if has_existing_encrypted_store(data_dir) {
                        return Err(StorageError::Keyring(
                            "OS keyring has no master key while history.db/vault.db already exists; refusing to generate replacement key".to_owned(),
                        ));
                    }
                    let key = generate_master_key();
                    if system
                        .write_keyring_secret(KEYRING_SERVICE, MASTER_KEY_ACCOUNT, &key)
                        .is_ok()
                    {
                        return Ok(key);
                    }
                    write_local_master_key_atomic(&key_path, key.as_slice())?;
                    Ok(key)
                }
                Err(err) => {
                    let key_path = data_dir.join(MASTER_KEY_FILE);
                    if key_path.exists() {
                        return load_or_create_local_key(data_dir);
                    }
                    if has_existing_encrypted_store(data_dir) {
                        return Err(StorageError::Keyring(format!(
                            "OS keyring unavailable while encrypted store exists (fail-closed): {err}"
                        )));
                    }
                    // Fresh install with no OS keyring service (e.g. headless CI/container).
                    let key = generate_master_key();
                    write_local_master_key_atomic(&key_path, key.as_slice())?;
                    Ok(key)
                }
            }
        }
        SecretStorePolicy::LocalProtectedFileWithKeyringMigration => {
            let key_path = data_dir.join(MASTER_KEY_FILE);
            if !key_path.exists()
                && let Ok(Some(legacy)) =
                    system.read_keyring_secret(KEYRING_SERVICE, MASTER_KEY_ACCOUNT)
                && let Some(decoded) = decode_master_key_bytes(legacy)
            {
                write_local_master_key_atomic(&key_path, decoded.as_slice())?;
                return Ok(decoded);
            }
            load_or_create_local_key(data_dir)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hkdf_key_derivation_is_deterministic_and_distinct() {
        let master = [0x42u8; 32];
        let k1 = DerivedStorageKeys::derive_from_master(&master);
        let k2 = DerivedStorageKeys::derive_from_master(&master);
        assert!(k1.is_ok() && k2.is_ok());
        if let (Ok(a), Ok(b)) = (k1, k2) {
            assert_eq!(a.db_key_hex.as_str(), b.db_key_hex.as_str());
            assert_eq!(*a.blob_key, *b.blob_key);
            assert_ne!(a.db_key_hex.as_str(), hex::encode(*a.blob_key));
        }
    }

    #[test]
    fn master_key_handles_trailing_newline_and_refuses_to_overwrite_corrupt_key_or_existing_db() {
        let base = std::env::temp_dir().join(format!("cbx-cfg-inv06-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        assert!(fs::create_dir_all(&base).is_ok());

        // 1. 64-hex key with trailing newline must decode cleanly (never treated as corrupt).
        let hex_with_nl = format!("{}\n", "ab".repeat(32));
        assert!(fs::write(base.join(MASTER_KEY_FILE), &hex_with_nl).is_ok());
        let ok = load_or_create_local_key(&base);
        assert!(ok.is_ok());

        // 2. Corrupt `.master.key` must fail closed and preserve original bytes untouched.
        assert!(fs::write(base.join(MASTER_KEY_FILE), b"corrupt-key").is_ok());
        assert!(load_or_create_local_key(&base).is_err());
        assert_eq!(
            fs::read(base.join(MASTER_KEY_FILE)).ok().as_deref(),
            Some(b"corrupt-key".as_slice())
        );

        // 3. Missing `.master.key` when `history.db` already exists must fail closed.
        let _ = fs::remove_file(base.join(MASTER_KEY_FILE));
        assert!(fs::write(base.join("history.db"), b"existing-encrypted-db").is_ok());
        assert!(load_or_create_local_key(&base).is_err());
        assert!(!base.join(MASTER_KEY_FILE).exists());

        // 4. Corrupt `config.toml` is backed up to `.corrupt.<ts>.bak` before returning defaults.
        assert!(fs::write(base.join("config.toml"), b"[[broken = toml").is_ok());
        let _cfg = load_config(&base);
        let has_backup = fs::read_dir(&base)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("config.toml.corrupt.") && n.ends_with(".bak"))
            });
        assert!(has_backup);

        let _ = fs::remove_dir_all(&base);
    }
}
