//! Client-side zero-trust end-to-end encryption envelopes (`CBXSYNC1`):
//! - Session-reusable [`E2eeMasterKey`] derived once from user passphrase + 16-byte repository
//!   salt via `Argon2id` + `HKDF-SHA256` and zeroized automatically on drop
//! - Authenticated encryption with `XChaCha20-Poly1305` (24-byte random nonce) binding explicit
//!   contextual path `aad` bytes to defeat server-side file-swap and replay attacks

use std::sync::atomic::{AtomicUsize, Ordering};

use cbx_domain::StorageError;
use cbx_storage::{
    AEAD_KEY_LEN, AEAD_SALT_LEN, AeadEnvelope, AeadEnvelopeKey, DEFAULT_ARGON2_M_COST_KIB,
    DEFAULT_ARGON2_T_COST, MIN_AEAD_PASSPHRASE_BYTES, generate_aead_salt,
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

static ARGON2_DERIVE_CALLS: AtomicUsize = AtomicUsize::new(0);

use crate::error::SyncError;

/// 8-byte wire format magic identifying ClipboardX E2EE sync envelopes.
pub const E2EE_ENVELOPE_MAGIC: &[u8; 8] = b"CBXSYNC1";

/// Required byte length of the per-repository KDF salt stored in `repo_meta.json`.
pub const E2EE_REPO_SALT_LEN: usize = AEAD_SALT_LEN;

const HKDF_SYNC_AEAD_INFO: &[u8] = b"clipboardx.sync.e2ee.aead.v1";

/// Zeroizing 256-bit symmetric master key derived once per synchronization session so multi-batch
/// push/pull runs do not repeat expensive `Argon2id` hashing on every envelope.
#[derive(Clone)]
pub struct E2eeMasterKey {
    inner: AeadEnvelopeKey,
}

impl E2eeMasterKey {
    /// Derives a 256-bit AEAD key from `passphrase` and `repo_salt` using `Argon2id` (`64 MiB`,
    /// `t = 3`, `p = 1`) followed by domain-separated `HKDF-SHA256` expansion.
    pub fn derive(
        passphrase: &[u8],
        repo_salt: &[u8; E2EE_REPO_SALT_LEN],
    ) -> Result<Self, SyncError> {
        Self::derive_with_cost(
            passphrase,
            repo_salt,
            DEFAULT_ARGON2_M_COST_KIB,
            DEFAULT_ARGON2_T_COST,
        )
    }

    fn derive_with_cost(
        passphrase: &[u8],
        repo_salt: &[u8; E2EE_REPO_SALT_LEN],
        m_cost_kib: u32,
        t_cost: u32,
    ) -> Result<Self, SyncError> {
        if passphrase.len() < MIN_AEAD_PASSPHRASE_BYTES {
            return Err(SyncError::InvalidPassphrase(format!(
                "sync E2EE passphrase must be at least {MIN_AEAD_PASSPHRASE_BYTES} bytes"
            )));
        }
        Self::derive_with_cost_unchecked(passphrase, repo_salt, m_cost_kib, t_cost)
    }

    /// Derives a key for an already-existing sync repository whose passphrase predates the
    /// 8-byte policy; new repository bootstrap must keep using [`Self::derive`].
    pub fn derive_legacy(
        passphrase: &[u8],
        repo_salt: &[u8; E2EE_REPO_SALT_LEN],
    ) -> Result<Self, SyncError> {
        Self::derive_with_cost_unchecked(
            passphrase,
            repo_salt,
            DEFAULT_ARGON2_M_COST_KIB,
            DEFAULT_ARGON2_T_COST,
        )
    }

    fn derive_with_cost_unchecked(
        passphrase: &[u8],
        repo_salt: &[u8; E2EE_REPO_SALT_LEN],
        m_cost_kib: u32,
        t_cost: u32,
    ) -> Result<Self, SyncError> {
        ARGON2_DERIVE_CALLS.fetch_add(1, Ordering::AcqRel);
        let inner = AeadEnvelopeKey::derive_argon2id_hkdf_with_cost_legacy(
            passphrase,
            repo_salt,
            HKDF_SYNC_AEAD_INFO,
            m_cost_kib,
            t_cost,
        )
        .map_err(|err| SyncError::Crypto(format!("E2EE key derivation failed: {err}")))?;
        Ok(Self { inner })
    }

    /// Reconstructs an [`E2eeMasterKey`] directly from a previously derived and sealed 256-bit
    /// AEAD key without re-running `Argon2id`.
    pub fn from_raw_key(raw: [u8; AEAD_KEY_LEN]) -> Self {
        Self {
            inner: AeadEnvelopeKey::from_raw(raw),
        }
    }

    /// Exports a zeroizing copy of the 256-bit derived AEAD key for sealed credential caching.
    pub fn to_raw_key(&self) -> Zeroizing<[u8; AEAD_KEY_LEN]> {
        self.inner.to_raw()
    }

    /// Computes a deterministic SHA-256 fingerprint of `passphrase` used strictly as an in-memory
    /// or sealed cache-key binding (never exposing the raw passphrase).
    pub fn passphrase_fingerprint_hex(passphrase: &[u8]) -> String {
        let digest = Sha256::digest(passphrase);
        hex::encode(digest)
    }

    /// Total number of `Argon2id` key derivations executed in this process (diagnostic/test metric).
    pub fn argon2_derive_count() -> usize {
        ARGON2_DERIVE_CALLS.load(Ordering::Acquire)
    }

    pub(crate) fn envelope_key(&self) -> &AeadEnvelopeKey {
        &self.inner
    }
}

/// Generates a fresh 128-bit cryptographically random repository salt.
pub fn generate_repo_salt() -> [u8; E2EE_REPO_SALT_LEN] {
    generate_aead_salt()
}

/// Seals `plaintext` into a `CBXSYNC1 || 24B-Nonce || XChaCha20-Poly1305(plaintext, aad)` envelope.
pub fn seal_e2ee_payload(
    key: &E2eeMasterKey,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, SyncError> {
    AeadEnvelope::seal_framed(E2EE_ENVELOPE_MAGIC, key.envelope_key(), aad, plaintext)
        .map_err(|err| SyncError::Crypto(format!("XChaCha20-Poly1305 seal failed: {err}")))
}

/// Authenticates and decrypts a `CBXSYNC1` envelope against `key` and expected context `aad`.
pub fn open_e2ee_payload(
    key: &E2eeMasterKey,
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, SyncError> {
    open_e2ee_payload_zeroizing(key, aad, ciphertext).map(|plain| plain.to_vec())
}

pub(crate) fn open_e2ee_payload_zeroizing(
    key: &E2eeMasterKey,
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>, SyncError> {
    AeadEnvelope::open_framed(E2EE_ENVELOPE_MAGIC, key.envelope_key(), aad, ciphertext)
        .map_err(|err| match err {
            StorageError::InvalidMasterPassword | StorageError::Crypto(_) => {
                SyncError::AuthenticationFailed(
                    "AEAD authentication tag mismatch (wrong passphrase, corrupted payload, or mismatched AAD)"
                        .to_owned(),
                )
            }
            other => SyncError::Crypto(other.to_string()),
        })
}

#[cfg(test)]
mod tests {
    use proptest::collection::vec as prop_vec;
    use proptest::prelude::any;
    use proptest::test_runner::{Config, TestCaseError, TestRunner};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn legacy_sync_repo_keys_allow_old_short_passphrases_without_relaxing_new_repo_policy() {
        let salt = [0x24u8; 16];
        assert!(E2eeMasterKey::derive(b"old6ch", &salt).is_err());
        assert!(E2eeMasterKey::derive_legacy(b"old6ch", &salt).is_ok());
        assert!(E2eeMasterKey::derive_legacy(b"abc", &salt).is_err());
    }

    #[test]
    fn counterexample_aad_path_swap_wrong_passphrase_and_short_passphrase_are_rejected()
    -> TestResult {
        assert!(E2eeMasterKey::derive(b"abc", &[0x11; 16]).is_err());

        let salt_a = [0x42u8; 16];
        let salt_b = [0x99u8; 16];
        let key_good = E2eeMasterKey::derive_with_cost(b"correct-horse-battery", &salt_a, 1024, 1)?;
        let key_wrong_pass =
            E2eeMasterKey::derive_with_cost(b"wrong-horse-battery!!", &salt_a, 1024, 1)?;
        let key_wrong_salt =
            E2eeMasterKey::derive_with_cost(b"correct-horse-battery", &salt_b, 1024, 1)?;

        let secret_clip = b"super-confidential-clipboard-token-sk_live_987654321";
        let sealed = seal_e2ee_payload(&key_good, b"batch:node01:1", secret_clip)?;

        // Ciphertext must never expose plaintext substrings.
        assert!(!sealed.windows(secret_clip.len()).any(|w| w == secret_clip));

        // Authentic key + exact AAD decrypts cleanly.
        let opened = open_e2ee_payload(&key_good, b"batch:node01:1", &sealed)?;
        assert_eq!(opened, secret_clip);

        // Counterexample 1: Server renames/swaps `node01:1` envelope onto `node01:2`.
        assert!(matches!(
            open_e2ee_payload(&key_good, b"batch:node01:2", &sealed),
            Err(SyncError::AuthenticationFailed(_))
        ));

        // Counterexample 2: Wrong passphrase or wrong repository salt must fail authentication.
        assert!(matches!(
            open_e2ee_payload(&key_wrong_pass, b"batch:node01:1", &sealed),
            Err(SyncError::AuthenticationFailed(_))
        ));
        assert!(matches!(
            open_e2ee_payload(&key_wrong_salt, b"batch:node01:1", &sealed),
            Err(SyncError::AuthenticationFailed(_))
        ));

        Ok(())
    }

    #[test]
    fn proptest_e2ee_roundtrip_zero_plaintext_leak_and_single_bit_tamper_rejection() -> TestResult {
        let salt = [0x5Au8; 16];
        let key = E2eeMasterKey::derive_with_cost(b"proptest-session-master-key", &salt, 1024, 1)?;

        let mut config = Config::with_cases(96);
        config.failure_persistence = None;
        let mut runner = TestRunner::new(config);

        let strategy = (
            prop_vec(any::<u8>(), 0..=4096),
            prop_vec(any::<u8>(), 1..=128),
            any::<usize>(),
            0u8..8u8,
        );

        runner
            .run(&strategy, |(plaintext, aad, idx_seed, bit_pos)| {
                let sealed = seal_e2ee_payload(&key, &aad, &plaintext)
                    .map_err(|err| TestCaseError::fail(format!("seal failed: {err}")))?;

                if plaintext.len() >= 16
                    && plaintext.iter().any(|&b| b != plaintext[0])
                    && sealed
                        .windows(plaintext.len())
                        .any(|w| w == plaintext.as_slice())
                {
                    return Err(TestCaseError::fail("ciphertext leaked plaintext substring"));
                }

                let opened = open_e2ee_payload(&key, &aad, &sealed)
                    .map_err(|err| TestCaseError::fail(format!("open failed: {err}")))?;
                if opened != plaintext {
                    return Err(TestCaseError::fail("decrypted plaintext mismatch"));
                }

                // Flipping any single bit anywhere in `[magic || nonce || ciphertext || tag]` must fail.
                let flip_idx = idx_seed % sealed.len();
                let mut tampered = sealed;
                tampered[flip_idx] ^= 1u8 << bit_pos;
                if open_e2ee_payload(&key, &aad, &tampered).is_ok() {
                    return Err(TestCaseError::fail(
                        "1-bit tampered E2EE envelope unexpectedly authenticated",
                    ));
                }

                Ok(())
            })
            .map_err(|err| std::io::Error::other(err.to_string()))?;

        Ok(())
    }
}
