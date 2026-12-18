//! Argon2id + XChaCha20-Poly1305 passphrase envelope sealing and owner-only permission helpers
//! for the encrypted account vault (`vault.key.json`).

use std::fs;
use std::path::Path;

use argon2::{Algorithm, Argon2, Params, Version};
use cbx_model::StorageError;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::Rng;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::fs_atomic::write_bytes_atomic_owner_only;

pub(crate) const DEK_LEN: usize = 32;
const ENVELOPE_AAD: &[u8] = b"clipboardx.vault.envelope.v1";
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PassphraseEnvelope {
    version: u8,
    salt_hex: String,
    nonce_hex: String,
    wrapped_dek_hex: String,
}

pub(crate) fn validate_passphrase(passphrase: &[u8]) -> Result<(), StorageError> {
    if passphrase.len() < 4 {
        return Err(StorageError::Crypto(
            "vault passphrase must be at least 4 bytes".to_owned(),
        ));
    }
    Ok(())
}

fn derive_kek(passphrase: &[u8], salt: &[u8]) -> Result<Zeroizing<[u8; DEK_LEN]>, StorageError> {
    let params = Params::new(64 * 1024, 3, 1, Some(DEK_LEN))
        .map_err(|err| StorageError::Crypto(format!("invalid argon2 params: {err}")))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut kek = Zeroizing::new([0u8; DEK_LEN]);
    argon2
        .hash_password_into(passphrase, salt, &mut *kek)
        .map_err(|err| StorageError::Crypto(format!("argon2id KDF failed: {err}")))?;
    Ok(kek)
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

    let mut salt = [0u8; SALT_LEN];
    rand::rng().fill_bytes(&mut salt);
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce_bytes);

    let kek = derive_kek(passphrase, &salt)?;
    let cipher = XChaCha20Poly1305::new((&*kek).into());
    let nonce = XNonce::from(nonce_bytes);
    let wrapped = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: dek,
                aad: ENVELOPE_AAD,
            },
        )
        .map_err(|err| StorageError::Crypto(format!("encrypt vault DEK failed: {err}")))?;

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

    if nonce_raw.len() != NONCE_LEN {
        return Err(StorageError::Crypto(
            "invalid vault envelope nonce length".to_owned(),
        ));
    }
    let mut nonce_arr = [0u8; NONCE_LEN];
    nonce_arr.copy_from_slice(&nonce_raw);

    let kek = derive_kek(passphrase, &salt)?;
    let cipher = XChaCha20Poly1305::new((&*kek).into());
    let plain = Zeroizing::new(
        cipher
            .decrypt(
                &XNonce::from(nonce_arr),
                Payload {
                    msg: &wrapped,
                    aad: ENVELOPE_AAD,
                },
            )
            .map_err(|_| StorageError::Crypto("invalid vault passphrase".to_owned()))?,
    );

    if plain.len() != DEK_LEN {
        return Err(StorageError::Crypto(
            "decrypted vault DEK has invalid length".to_owned(),
        ));
    }

    let mut dek = Zeroizing::new([0u8; DEK_LEN]);
    dek.copy_from_slice(&plain);
    Ok(dek)
}
