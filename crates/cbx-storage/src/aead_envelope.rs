//! Unified `Argon2id` (+ optional `HKDF-SHA256`) and `XChaCha20-Poly1305` authenticated
//! envelope primitives shared across vault DEK wrapping, WebDAV E2EE sync, and `.cbx` archives.

use argon2::{Algorithm, Argon2, Params, Version};
use cbx_domain::StorageError;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::Rng;
use sha2::Sha256;
use zeroize::Zeroizing;

/// 256-bit symmetric key length for `XChaCha20-Poly1305`.
pub const AEAD_KEY_LEN: usize = 32;
/// 128-bit random KDF salt length.
pub const AEAD_SALT_LEN: usize = 16;
/// 192-bit random extended nonce length for `XChaCha20-Poly1305`.
pub const AEAD_NONCE_LEN: usize = 24;
/// 128-bit Poly1305 authentication tag length.
pub const AEAD_TAG_LEN: usize = 16;
/// Minimum accepted passphrase byte length across storage, sync, and archive envelopes.
pub const MIN_AEAD_PASSPHRASE_BYTES: usize = 8;
/// Legacy minimum accepted only when opening data written before the stricter policy.
pub const MIN_LEGACY_AEAD_PASSPHRASE_BYTES: usize = 4;
/// Standard interactive `Argon2id` memory cost (`64 MiB`).
pub const DEFAULT_ARGON2_M_COST_KIB: u32 = 64 * 1024;
/// Standard interactive `Argon2id` iteration count (`t = 3`).
pub const DEFAULT_ARGON2_T_COST: u32 = 3;

/// Validates that `passphrase` meets [`MIN_AEAD_PASSPHRASE_BYTES`].
pub fn validate_aead_passphrase(passphrase: &[u8]) -> Result<(), StorageError> {
    if passphrase.len() < MIN_AEAD_PASSPHRASE_BYTES {
        return Err(StorageError::VaultPassphraseTooShort);
    }
    Ok(())
}

/// Generates a fresh 128-bit cryptographically random KDF salt.
pub fn generate_aead_salt() -> [u8; AEAD_SALT_LEN] {
    let mut salt = [0u8; AEAD_SALT_LEN];
    rand::rng().fill_bytes(&mut salt);
    salt
}

/// Generates a fresh 192-bit cryptographically random `XChaCha20-Poly1305` nonce.
pub fn generate_aead_nonce() -> [u8; AEAD_NONCE_LEN] {
    let mut nonce = [0u8; AEAD_NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce);
    nonce
}

/// Zeroizing 256-bit `XChaCha20-Poly1305` key derived once per session or archive transaction.
#[derive(Clone)]
pub struct AeadEnvelopeKey {
    key: Zeroizing<[u8; AEAD_KEY_LEN]>,
}

impl AeadEnvelopeKey {
    /// Derives a 256-bit key via `Argon2id` (`64 MiB`, `t = 3`, `p = 1`).
    pub fn derive_argon2id(passphrase: &[u8], salt: &[u8]) -> Result<Self, StorageError> {
        Self::derive_argon2id_with_cost(
            passphrase,
            salt,
            DEFAULT_ARGON2_M_COST_KIB,
            DEFAULT_ARGON2_T_COST,
        )
    }

    /// Derives a 256-bit key via `Argon2id` with explicit `(m_cost_kib, t_cost)` parameters.
    pub fn derive_argon2id_with_cost(
        passphrase: &[u8],
        salt: &[u8],
        m_cost_kib: u32,
        t_cost: u32,
    ) -> Result<Self, StorageError> {
        Self::derive_argon2id_with_cost_min(
            passphrase,
            salt,
            m_cost_kib,
            t_cost,
            MIN_AEAD_PASSPHRASE_BYTES,
        )
    }

    fn derive_argon2id_with_cost_min(
        passphrase: &[u8],
        salt: &[u8],
        m_cost_kib: u32,
        t_cost: u32,
        min_passphrase_bytes: usize,
    ) -> Result<Self, StorageError> {
        if passphrase.len() < min_passphrase_bytes {
            return Err(StorageError::VaultPassphraseTooShort);
        }
        let params = Params::new(m_cost_kib, t_cost, 1, Some(AEAD_KEY_LEN))
            .map_err(|err| StorageError::crypto(format!("invalid argon2id params: {err}")))?;
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let mut derived = Zeroizing::new([0u8; AEAD_KEY_LEN]);
        argon2
            .hash_password_into(passphrase, salt, &mut *derived)
            .map_err(|err| StorageError::crypto(format!("argon2id KDF failed: {err}")))?;
        Ok(Self { key: derived })
    }

    /// Derives a legacy key for opening vaults, archives, or sync repositories created before
    /// the 8-byte policy; never use this path when creating new encrypted data.
    pub fn derive_argon2id_legacy(passphrase: &[u8], salt: &[u8]) -> Result<Self, StorageError> {
        Self::derive_argon2id_with_cost_min(
            passphrase,
            salt,
            DEFAULT_ARGON2_M_COST_KIB,
            DEFAULT_ARGON2_T_COST,
            MIN_LEGACY_AEAD_PASSPHRASE_BYTES,
        )
    }

    /// Derives a 256-bit key via `Argon2id` followed by domain-separated `HKDF-SHA256` expansion.
    pub fn derive_argon2id_hkdf_with_cost(
        passphrase: &[u8],
        salt: &[u8],
        hkdf_info: &[u8],
        m_cost_kib: u32,
        t_cost: u32,
    ) -> Result<Self, StorageError> {
        let ikm = Self::derive_argon2id_with_cost(passphrase, salt, m_cost_kib, t_cost)?;
        Self::expand_hkdf_sha256(&ikm, salt, hkdf_info)
    }

    /// Legacy-opening variant of `derive_argon2id_hkdf_with_cost` for existing sync repositories.
    pub fn derive_argon2id_hkdf_with_cost_legacy(
        passphrase: &[u8],
        salt: &[u8],
        hkdf_info: &[u8],
        m_cost_kib: u32,
        t_cost: u32,
    ) -> Result<Self, StorageError> {
        let ikm = Self::derive_argon2id_with_cost_min(
            passphrase,
            salt,
            m_cost_kib,
            t_cost,
            MIN_LEGACY_AEAD_PASSPHRASE_BYTES,
        )?;
        Self::expand_hkdf_sha256(&ikm, salt, hkdf_info)
    }

    fn expand_hkdf_sha256(ikm: &Self, salt: &[u8], hkdf_info: &[u8]) -> Result<Self, StorageError> {
        let hk = Hkdf::<Sha256>::new(Some(salt), ikm.as_bytes());
        let mut expanded = Zeroizing::new([0u8; AEAD_KEY_LEN]);
        hk.expand(hkdf_info, &mut *expanded)
            .map_err(|err| StorageError::crypto(format!("HKDF-SHA256 expand failed: {err}")))?;
        Ok(Self { key: expanded })
    }

    /// Wraps an already-derived 256-bit key inside a zeroizing handle.
    pub fn from_raw(raw: [u8; AEAD_KEY_LEN]) -> Self {
        Self {
            key: Zeroizing::new(raw),
        }
    }

    /// Exports a zeroizing copy of the raw 256-bit key.
    pub fn to_raw(&self) -> Zeroizing<[u8; AEAD_KEY_LEN]> {
        Zeroizing::new(*self.key)
    }

    /// Borrows the raw 256-bit key slice.
    pub fn as_bytes(&self) -> &[u8; AEAD_KEY_LEN] {
        &self.key
    }
}

/// Stateless `XChaCha20-Poly1305` authenticated envelope sealer and opener supporting both
/// detached-nonce JSON manifests and self-framing `[magic || 24B-nonce || ciphertext || 16B-tag]`
/// binary streams.
pub struct AeadEnvelope;

impl AeadEnvelope {
    /// Encrypts `plaintext` under `(key, nonce, aad)`, returning `ciphertext || 16B-tag`.
    pub fn seal_detached(
        key: &AeadEnvelopeKey,
        nonce: &[u8; AEAD_NONCE_LEN],
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, StorageError> {
        let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
        cipher
            .encrypt(
                &XNonce::from(*nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|err| StorageError::crypto(format!("XChaCha20-Poly1305 seal failed: {err}")))
    }

    /// Authenticates and decrypts `ciphertext` under `(key, nonce, aad)` into a zeroizing buffer.
    pub fn open_detached(
        key: &AeadEnvelopeKey,
        nonce: &[u8; AEAD_NONCE_LEN],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, StorageError> {
        if ciphertext.len() < AEAD_TAG_LEN {
            return Err(StorageError::InvalidMasterPassword);
        }
        let cipher = XChaCha20Poly1305::new(key.as_bytes().into());
        let plain = cipher
            .decrypt(
                &XNonce::from(*nonce),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| StorageError::InvalidMasterPassword)?;
        Ok(Zeroizing::new(plain))
    }

    /// Seals `plaintext` into `magic || 24B-random-nonce || ciphertext || 16B-tag`.
    pub fn seal_framed(
        magic: &[u8],
        key: &AeadEnvelopeKey,
        aad: &[u8],
        plaintext: &[u8],
    ) -> Result<Vec<u8>, StorageError> {
        let nonce = generate_aead_nonce();
        let encrypted = Self::seal_detached(key, &nonce, aad, plaintext)?;
        let mut framed = Vec::with_capacity(magic.len() + AEAD_NONCE_LEN + encrypted.len());
        framed.extend_from_slice(magic);
        framed.extend_from_slice(&nonce);
        framed.extend_from_slice(&encrypted);
        Ok(framed)
    }

    /// Verifies `expected_magic`, extracts the 24-byte `XNonce`, and decrypts `framed`.
    pub fn open_framed(
        expected_magic: &[u8],
        key: &AeadEnvelopeKey,
        aad: &[u8],
        framed: &[u8],
    ) -> Result<Zeroizing<Vec<u8>>, StorageError> {
        let header_len = expected_magic.len() + AEAD_NONCE_LEN;
        if framed.len() < header_len + AEAD_TAG_LEN {
            return Err(StorageError::crypto(
                "AEAD framed envelope truncated below minimum header + tag length".to_owned(),
            ));
        }
        if &framed[..expected_magic.len()] != expected_magic {
            return Err(StorageError::crypto(
                "AEAD framed envelope header magic mismatch".to_owned(),
            ));
        }
        let mut nonce = [0u8; AEAD_NONCE_LEN];
        nonce.copy_from_slice(&framed[expected_magic.len()..header_len]);
        Self::open_detached(key, &nonce, aad, &framed[header_len..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_passphrase_can_open_old_envelopes_but_strict_creation_requires_eight_bytes() {
        assert!(matches!(
            AeadEnvelopeKey::derive_argon2id_with_cost(b"old6ch", &[0x33; 16], 1024, 1),
            Err(StorageError::VaultPassphraseTooShort)
        ));
        let ok = AeadEnvelopeKey::derive_argon2id_legacy(b"old6ch", &[0x33; 16]);
        assert!(ok.is_ok());
        assert!(AeadEnvelopeKey::derive_argon2id_legacy(b"abc", &[0x33; 16]).is_err());
    }

    #[test]
    fn counterexample_aead_envelope_rejects_aad_swap_magic_mismatch_and_short_passphrase() {
        assert!(matches!(
            AeadEnvelopeKey::derive_argon2id_with_cost(b"abc", &[0x11; 16], 1024, 1),
            Err(StorageError::VaultPassphraseTooShort)
        ));
        let Ok(key) =
            AeadEnvelopeKey::derive_argon2id_with_cost(b"valid-pass", &[0x22; 16], 1024, 1)
        else {
            panic!("expected valid KDF derivation");
        };
        let Ok(framed) =
            AeadEnvelope::seal_framed(b"CBXTEST1", &key, b"blob:aaa", b"top-secret-payload")
        else {
            panic!("expected seal_framed success");
        };
        let Ok(opened) = AeadEnvelope::open_framed(b"CBXTEST1", &key, b"blob:aaa", &framed) else {
            panic!("expected open_framed success");
        };
        assert_eq!(&opened[..], b"top-secret-payload");

        assert!(AeadEnvelope::open_framed(b"CBXTEST1", &key, b"blob:bbb", &framed).is_err());
        assert!(AeadEnvelope::open_framed(b"CBXTEST2", &key, b"blob:aaa", &framed).is_err());
    }
}
