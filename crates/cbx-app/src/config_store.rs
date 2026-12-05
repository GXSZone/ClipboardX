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

/// Loads `config.toml` from `data_dir`, falling back cleanly to defaults when absent or corrupt.
pub fn load_config(data_dir: &Path) -> AppConfig {
    let path = data_dir.join("config.toml");
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    let mut cfg: AppConfig = toml::from_str(&raw).unwrap_or_default();
    cfg.ui_scale_percent = cfg.ui_scale_percent.clamp(100, 140);
    cfg
}

/// Atomically persists `config.toml` inside `data_dir`.
pub fn save_config(data_dir: &Path, config: &AppConfig) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join("config.toml");
    let tmp = data_dir.join(format!("config.{}.tmp", std::process::id()));
    let encoded = toml::to_string_pretty(config)
        .map_err(|err| std::io::Error::other(format!("serialize config.toml failed: {err}")))?;
    fs::write(&tmp, encoded)?;
    fs::rename(&tmp, &path)
}

fn decode_master_key_bytes(raw: Zeroizing<Vec<u8>>) -> Option<Zeroizing<Vec<u8>>> {
    if raw.len() == MASTER_KEY_LEN {
        return Some(raw);
    }
    if raw.len() == MASTER_KEY_LEN * 2
        && let Ok(text) = std::str::from_utf8(&raw)
        && let Ok(decoded) = hex::decode(text.trim())
        && decoded.len() == MASTER_KEY_LEN
    {
        return Some(Zeroizing::new(decoded));
    }
    None
}

fn generate_master_key() -> Zeroizing<Vec<u8>> {
    let mut key = Zeroizing::new(vec![0u8; MASTER_KEY_LEN]);
    rand::rng().fill(key.as_mut_slice());
    key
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
        if let Some(decoded) = decode_master_key_bytes(raw) {
            return Ok(decoded);
        }
    }
    let key = generate_master_key();
    fs::write(&key_path, key.as_slice())
        .map_err(|err| StorageError::Keyring(format!("write .master.key failed: {err}")))?;
    Ok(key)
}

/// Resolves or creates the 32-byte master key using the platform secret store policy.
/// When `isolated_local` is true (e.g. `CLIPBOARDX_DATA_DIR` set), never touches host OS keyring.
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
            if let Ok(Some(existing)) =
                system.read_keyring_secret(KEYRING_SERVICE, MASTER_KEY_ACCOUNT)
                && let Some(decoded) = decode_master_key_bytes(existing)
            {
                return Ok(decoded);
            }
            let key = generate_master_key();
            if system
                .write_keyring_secret(KEYRING_SERVICE, MASTER_KEY_ACCOUNT, &key)
                .is_ok()
            {
                return Ok(key);
            }
            load_or_create_local_key(data_dir)
        }
        SecretStorePolicy::LocalProtectedFileWithKeyringMigration => {
            let key_path = data_dir.join(MASTER_KEY_FILE);
            if !key_path.exists()
                && let Ok(Some(legacy)) =
                    system.read_keyring_secret(KEYRING_SERVICE, MASTER_KEY_ACCOUNT)
                && let Some(decoded) = decode_master_key_bytes(legacy)
            {
                let _ = fs::create_dir_all(data_dir);
                let _ = fs::write(&key_path, decoded.as_slice());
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
}
