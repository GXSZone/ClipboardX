//! Argon2id + XChaCha20-Poly1305 passphrase envelope sealing and owner-only permission helpers
//! for the encrypted account vault (`vault.key.json`), backed by [`crate::aead_envelope`].

use std::fs;
use std::path::Path;

use cbx_model::StorageError;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::aead_envelope::{
    AEAD_KEY_LEN, AEAD_NONCE_LEN, AeadEnvelope, AeadEnvelopeKey, generate_aead_nonce,
    generate_aead_salt, validate_aead_passphrase,
};
use crate::fs_atomic::write_bytes_atomic_owner_only;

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
            .map_err(|err| StorageError::BlobIo(format!("create vault envelope dir: {err}")))?;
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
        .map_err(|err| StorageError::BlobIo(format!("serialize envelope failed: {err}")))?;

    write_bytes_atomic_owner_only(path, &json)
        .map_err(|err| StorageError::BlobIo(format!("persist vault envelope failed: {err}")))?;
    Ok(())
}

pub(crate) fn unwrap_passphrase_envelope(
    path: &Path,
    passphrase: &[u8],
) -> Result<Zeroizing<[u8; DEK_LEN]>, StorageError> {
    if !path.exists() {
        return Err(StorageError::NotFound(
            "vault passphrase envelope missing".to_owned(),
        ));
    }

    let raw = fs::read(path)
        .map_err(|err| StorageError::BlobIo(format!("read vault envelope failed: {err}")))?;
    let envelope: PassphraseEnvelope = serde_json::from_slice(&raw)
        .map_err(|err| StorageError::Crypto(format!("corrupt vault envelope: {err}")))?;

    let salt = hex::decode(&envelope.salt_hex)
        .map_err(|err| StorageError::Crypto(format!("decode salt failed: {err}")))?;
    let nonce_raw = hex::decode(&envelope.nonce_hex)
        .map_err(|err| StorageError::Crypto(format!("decode nonce failed: {err}")))?;
    let wrapped = hex::decode(&envelope.wrapped_dek_hex)
        .map_err(|err| StorageError::Crypto(format!("decode wrapped DEK failed: {err}")))?;

    if nonce_raw.len() != AEAD_NONCE_LEN {
        return Err(StorageError::Crypto(
            "invalid vault envelope nonce length".to_owned(),
        ));
    }
    let mut nonce_arr = [0u8; AEAD_NONCE_LEN];
    nonce_arr.copy_from_slice(&nonce_raw);

    let kek = AeadEnvelopeKey::derive_argon2id(passphrase, &salt)?;
    let plain = AeadEnvelope::open_detached(&kek, &nonce_arr, ENVELOPE_AAD, &wrapped)?;
    if plain.len() != DEK_LEN {
        return Err(StorageError::Crypto(
            "decrypted vault DEK has invalid length".to_owned(),
        ));
    }

    let mut dek = Zeroizing::new([0u8; DEK_LEN]);
    dek.copy_from_slice(&plain);
    Ok(dek)
}
