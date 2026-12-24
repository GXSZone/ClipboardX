//! Argon2id + XChaCha20-Poly1305 passphrase envelope sealing and owner-only permission helpers
//! for the encrypted account vault (`vault.key.json`), backed by [`crate::aead_envelope`].

use std::fs;
use std::path::Path;

use cbx_domain::StorageError;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::aead_envelope::{
    AEAD_KEY_LEN, AEAD_NONCE_LEN, AeadEnvelope, AeadEnvelopeKey, generate_aead_nonce,
    generate_aead_salt, validate_aead_passphrase,
};
use cbx_config::fs_atomic::write_bytes_atomic_owner_only;

pub(crate) const DEK_LEN: usize = AEAD_KEY_LEN;
const ENVELOPE_AAD: &[u8] = b"clipboardx.vault.envelope.v1";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PassphraseEnvelope {
    version: u8,
    salt_hex: String,
    nonce_hex: String,
    wrapped_dek_hex: String,
}

pub(crate) fn validate_passphrase(passphrase: &[u8]) -> Result<(), StorageError> {
    validate_aead_passphrase(passphrase)
}

pub(crate) fn write_passphrase_envelope(
    path: &Path,
    passphrase: &[u8],
    dek: &[u8; DEK_LEN],
) -> Result<(), StorageError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| StorageError::blob_io(format!("create vault envelope dir: {err}")))?;
    }

    let salt = generate_aead_salt();
    let nonce_bytes = generate_aead_nonce();
    let kek = AeadEnvelopeKey::derive_argon2id(passphrase, &salt)?;
    let wrapped = AeadEnvelope::seal_detached(&kek, &nonce_bytes, ENVELOPE_AAD, dek)?;

    let envelope = PassphraseEnvelope {
        version: 1,
        salt_hex: hex::encode(salt),
        nonce_hex: hex::encode(nonce_bytes),
        wrapped_dek_hex: hex::encode(wrapped),
    };
    let json = serde_json::to_vec_pretty(&envelope)
        .map_err(|err| StorageError::blob_io(format!("serialize envelope failed: {err}")))?;

    write_bytes_atomic_owner_only(path, &json)
        .map_err(|err| StorageError::blob_io(format!("persist vault envelope failed: {err}")))?;
    Ok(())
}

pub(crate) fn unwrap_passphrase_envelope(
    path: &Path,
    passphrase: &[u8],
) -> Result<Zeroizing<[u8; DEK_LEN]>, StorageError> {
    if !path.exists() {
        return Err(StorageError::not_found(
            "vault passphrase envelope missing".to_owned(),
        ));
    }

    let raw = fs::read(path)
        .map_err(|err| StorageError::blob_io(format!("read vault envelope failed: {err}")))?;
    let envelope: PassphraseEnvelope = serde_json::from_slice(&raw)
        .map_err(|err| StorageError::crypto(format!("corrupt vault envelope: {err}")))?;

    let salt = hex::decode(&envelope.salt_hex)
        .map_err(|err| StorageError::crypto(format!("decode salt failed: {err}")))?;
    let nonce_raw = hex::decode(&envelope.nonce_hex)
        .map_err(|err| StorageError::crypto(format!("decode nonce failed: {err}")))?;
    let wrapped = hex::decode(&envelope.wrapped_dek_hex)
        .map_err(|err| StorageError::crypto(format!("decode wrapped DEK failed: {err}")))?;

    if nonce_raw.len() != AEAD_NONCE_LEN {
        return Err(StorageError::crypto(
            "invalid vault envelope nonce length".to_owned(),
        ));
    }
    let mut nonce_arr = [0u8; AEAD_NONCE_LEN];
    nonce_arr.copy_from_slice(&nonce_raw);

    let kek = AeadEnvelopeKey::derive_argon2id_legacy(passphrase, &salt)?;
    let plain = AeadEnvelope::open_detached(&kek, &nonce_arr, ENVELOPE_AAD, &wrapped)?;
    if plain.len() != DEK_LEN {
        return Err(StorageError::crypto(
            "decrypted vault DEK has invalid length".to_owned(),
        ));
    }

    let mut dek = Zeroizing::new([0u8; DEK_LEN]);
    dek.copy_from_slice(&plain);
    Ok(dek)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn unwraps_legacy_short_passphrase_envelope() -> Result<(), Box<dyn std::error::Error>> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("cbx_vault_legacy_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir)?;
        let path = dir.join("vault.key.json");

        let salt = generate_aead_salt();
        let nonce = generate_aead_nonce();
        let dek = Zeroizing::new([0x5Au8; DEK_LEN]);
        let kek = AeadEnvelopeKey::derive_argon2id_legacy(b"oldpass", &salt)?;
        let wrapped = AeadEnvelope::seal_detached(&kek, &nonce, ENVELOPE_AAD, &*dek)?;
        let envelope = PassphraseEnvelope {
            version: 1,
            salt_hex: hex::encode(salt),
            nonce_hex: hex::encode(nonce),
            wrapped_dek_hex: hex::encode(wrapped),
        };
        fs::write(&path, serde_json::to_vec(&envelope)?)?;

        let opened = unwrap_passphrase_envelope(&path, b"oldpass")?;
        assert_eq!(&*opened, &*dek);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
