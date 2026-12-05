//! Linux Secret Service Fail-Closed keyring access and `0o600` local fallback secret store.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cbx_model::PlatformError;
use zeroize::Zeroizing;

/// Encodes `(service, account)` into a deterministic filesystem-safe filename for the local
/// protected fallback store.
pub fn fallback_secret_filename(service: &str, account: &str) -> String {
    let encode_part = |raw: &str| -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(raw.len() * 2);
        for &b in raw.as_bytes() {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
        out
    };
    format!("{}_{}.key", encode_part(service), encode_part(account))
}

/// Resolves the directory used for `0o600` protected fallback secrets when no D-Bus Secret Service
/// daemon is running (`$XDG_DATA_HOME/clipboardx/secrets` or `$HOME/.local/share/clipboardx/secrets`).
pub fn resolve_fallback_secret_dir(
    xdg_data_home: Option<&str>,
    home_dir: Option<&str>,
) -> Option<PathBuf> {
    if let Some(xdg) = xdg_data_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("clipboardx").join("secrets"));
    }
    let home = home_dir.map(str::trim).filter(|s| !s.is_empty())?;
    Some(
        PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("clipboardx")
            .join("secrets"),
    )
}

/// Reads a secret from `dir` strictly Fail-Closed (`NotFound => Ok(None)`, other errors => `Err`).
pub fn read_fallback_secret_in(
    dir: &Path,
    service: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
    let path = dir.join(fallback_secret_filename(service, account));
    match fs::read(&path) {
        Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(PlatformError::KeyringUnavailable(format!(
            "read protected fallback secret failed: {err}"
        ))),
    }
}

/// Atomically writes `secret` into `dir` with restrictive owner-only permissions (`0o600` on Unix).
pub fn write_fallback_secret_in(
    dir: &Path,
    service: &str,
    account: &str,
    secret: &[u8],
) -> Result<(), PlatformError> {
    fs::create_dir_all(dir).map_err(|err| {
        PlatformError::KeyringUnavailable(format!("create fallback secret dir failed: {err}"))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }

    let final_path = dir.join(fallback_secret_filename(service, account));
    let tmp_path = dir.join(format!(
        ".{}.tmp-{}",
        fallback_secret_filename(service, account),
        std::process::id()
    ));

    let write_res = (|| -> io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(secret)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(PlatformError::KeyringUnavailable(format!(
            "write protected fallback secret failed: {err}"
        )));
    }

    fs::rename(&tmp_path, &final_path).map_err(|err| {
        let _ = fs::remove_file(&tmp_path);
        PlatformError::KeyringUnavailable(format!("commit protected fallback secret failed: {err}"))
    })
}

/// Deletes a secret from `dir`, treating missing files as a harmless no-op.
pub fn delete_fallback_secret_in(
    dir: &Path,
    service: &str,
    account: &str,
) -> Result<(), PlatformError> {
    let path = dir.join(fallback_secret_filename(service, account));
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(PlatformError::KeyringUnavailable(format!(
            "delete protected fallback secret failed: {err}"
        ))),
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::PathBuf;

    use cbx_model::PlatformError;
    use keyring::Entry;
    use zeroize::Zeroizing;

    use crate::capabilities::probe_dbus_secret_service_bus;

    use super::{
        delete_fallback_secret_in, read_fallback_secret_in, resolve_fallback_secret_dir,
        write_fallback_secret_in,
    };

    fn fallback_dir() -> Result<PathBuf, PlatformError> {
        let xdg = std::env::var("XDG_DATA_HOME").ok();
        let home = std::env::var("HOME").ok();
        resolve_fallback_secret_dir(xdg.as_deref(), home.as_deref()).ok_or_else(|| {
            PlatformError::KeyringUnavailable(
                "cannot resolve Linux fallback secret directory (HOME unset)".to_owned(),
            )
        })
    }

    pub fn read_secret(
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        if !probe_dbus_secret_service_bus() {
            let dir = fallback_dir()?;
            return read_fallback_secret_in(&dir, service, account);
        }
        let entry = Entry::new(service, account)
            .map_err(|err| PlatformError::KeyringUnavailable(err.to_string()))?;
        match entry.get_secret() {
            Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(PlatformError::KeyringUnavailable(err.to_string())),
        }
    }

    pub fn write_secret(service: &str, account: &str, secret: &[u8]) -> Result<(), PlatformError> {
        if !probe_dbus_secret_service_bus() {
            let dir = fallback_dir()?;
            return write_fallback_secret_in(&dir, service, account, secret);
        }
        let entry = Entry::new(service, account)
            .map_err(|err| PlatformError::KeyringUnavailable(err.to_string()))?;
        entry
            .set_secret(secret)
            .map_err(|err| PlatformError::KeyringUnavailable(err.to_string()))
    }

    pub fn delete_secret(service: &str, account: &str) -> Result<(), PlatformError> {
        if !probe_dbus_secret_service_bus() {
            let dir = fallback_dir()?;
            return delete_fallback_secret_in(&dir, service, account);
        }
        let entry = Entry::new(service, account)
            .map_err(|err| PlatformError::KeyringUnavailable(err.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(PlatformError::KeyringUnavailable(err.to_string())),
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_model::PlatformError;
    use zeroize::Zeroizing;

    pub fn read_secret(
        _service: &str,
        _account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "Linux SecretService requires Linux host".to_owned(),
        ))
    }

    pub fn write_secret(
        _service: &str,
        _account: &str,
        _secret: &[u8],
    ) -> Result<(), PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "Linux SecretService requires Linux host".to_owned(),
        ))
    }

    pub fn delete_secret(_service: &str, _account: &str) -> Result<(), PlatformError> {
        Ok(())
    }
}

pub fn read_keyring_secret(
    service: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
    imp::read_secret(service, account)
}

pub fn write_keyring_secret(
    service: &str,
    account: &str,
    secret: &[u8],
) -> Result<(), PlatformError> {
    imp::write_secret(service, account, secret)
}

pub fn delete_keyring_secret(service: &str, account: &str) -> Result<(), PlatformError> {
    imp::delete_secret(service, account)
}
