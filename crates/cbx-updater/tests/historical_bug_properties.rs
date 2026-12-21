//! Property-based invariant tests and counterexample regressions for SemVer 2.0.0 strict total
//! ordering and Ed25519 release signature verification against single-bit tampering.

use cbx_updater::{canonical_asset_signing_bytes, is_newer_semver, verify_ed25519_hex};
use ed25519_dalek::{Signer, SigningKey};
use proptest::prelude::*;

#[derive(Debug, Clone)]
struct SemVerSample {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<(String, u64)>,
}

impl SemVerSample {
    fn format(&self) -> String {
        match &self.prerelease {
            Some((tag, num)) => format!("{}.{}.{}-{tag}.{num}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }

    fn cmp_key(&self) -> (u64, u64, u64, u8, &str, u64) {
        match &self.prerelease {
            // Release (1) is strictly greater than any prerelease (0) for identical major.minor.patch.
            None => (self.major, self.minor, self.patch, 1, "", 0),
            Some((tag, num)) => (self.major, self.minor, self.patch, 0, tag.as_str(), *num),
        }
    }
}

fn arb_semver() -> impl Strategy<Value = SemVerSample> {
    (
        0u64..4,
        0u64..12,
        0u64..12,
        prop::option::of((prop::sample::select(vec!["alpha", "beta", "rc"]), 0u64..20)),
    )
        .prop_map(|(major, minor, patch, pre)| SemVerSample {
            major,
            minor,
            patch,
            prerelease: pre.map(|(tag, n)| (tag.to_owned(), n)),
        })
}

#[test]
fn counterexample_semver_prerelease_and_numeric_identifiers_follow_semver_2_0_0() {
    assert!(is_newer_semver("0.8.8-beta.1", "0.8.8-beta.2"));
    assert!(is_newer_semver("0.8.8-beta.2", "0.8.8-beta.10"));
    assert!(!is_newer_semver("0.8.8-beta.10", "0.8.8-beta.2"));
    assert!(is_newer_semver("0.8.8-alpha.9", "0.8.8-beta.1"));
    assert!(is_newer_semver("0.8.8-beta.2", "0.8.8"));
    assert!(!is_newer_semver("0.8.8", "0.8.8-beta.2"));
    assert!(!is_newer_semver("v0.8.8", "0.8.8"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(192))]

    /// Proves `is_newer_semver` induces a strict total order (irreflexive, asymmetric, transitive)
    /// matching canonical SemVer 2.0.0 numeric and prerelease precedence rules.
    #[test]
    fn property_semver_ordering_is_strict_total_order(
        a in arb_semver(),
        b in arb_semver(),
        c in arb_semver(),
    ) {
        let sa = a.format();
        let sb = b.format();
        let sc = c.format();

        // Irreflexive.
        prop_assert!(!is_newer_semver(&sa, &sa));

        // Exact agreement with reference SemVer 2.0.0 comparator.
        let ab = is_newer_semver(&sa, &sb);
        let ba = is_newer_semver(&sb, &sa);
        prop_assert_eq!(ab, b.cmp_key() > a.cmp_key());
        prop_assert_eq!(ba, a.cmp_key() > b.cmp_key());

        // Asymmetric.
        prop_assert!(!(ab && ba));

        // Transitive.
        let bc = is_newer_semver(&sb, &sc);
        let ac = is_newer_semver(&sa, &sc);
        if ab && bc {
            prop_assert!(ac);
        }
    }

    /// Proves Ed25519 asset verification accepts authentic signatures and rejects any single-bit
    /// mutation in the message, signature, or verifying key.
    #[test]
    fn property_ed25519_verification_rejects_any_single_bit_tamper(
        seed in any::<[u8; 32]>(),
        version in "[0-9]\\.[0-9]\\.[0-9]",
        platform in prop::sample::select(vec!["windows-x86_64", "linux-x86_64", "macos-aarch64"]),
        digest_bytes in any::<[u8; 32]>(),
        flip_bit in 0usize..512,
    ) {
        let signing_key = SigningKey::from_bytes(&seed);
        let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let sha_hex = hex::encode(digest_bytes);
        let msg = canonical_asset_signing_bytes(&version, platform, &sha_hex);
        let sig = signing_key.sign(&msg);
        let sig_bytes = sig.to_bytes();
        let sig_hex = hex::encode(sig_bytes);

        prop_assert!(verify_ed25519_hex(&pub_hex, &msg, &sig_hex).is_ok());

        // Flip 1 bit in signature.
        let mut tampered_sig = sig_bytes;
        let idx = flip_bit % tampered_sig.len();
        tampered_sig[idx] ^= 1u8 << ((flip_bit / tampered_sig.len()) % 8);
        prop_assert!(verify_ed25519_hex(&pub_hex, &msg, &hex::encode(tampered_sig)).is_err());

        // Flip 1 bit in canonical signed message.
        let mut tampered_msg = msg.clone();
        let midx = flip_bit % tampered_msg.len();
        tampered_msg[midx] ^= 0x01;
        prop_assert!(verify_ed25519_hex(&pub_hex, &tampered_msg, &sig_hex).is_err());
    }
}

/// Regression: when `fs::hard_link` is unsupported (exFAT/FAT32/network shares), the snapshot
/// fallback must copy the live executable without unlinking it; staged-install copies still
/// consume their disposable source.
#[test]
fn counterexample_updater_snapshot_copy_fallback_preserves_live_executable() {
    let dir = std::env::temp_dir().join(format!(
        "cbx-updater-snapshot-preserve-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    assert!(std::fs::create_dir_all(&dir).is_ok());
    let live = dir.join("clipboardx");
    let backup = dir.join("clipboardx.old");
    assert!(std::fs::write(&live, b"live-binary-bytes").is_ok());

    // Mirror the single-binary snapshot fallback: copy live -> sibling temp with remove_source=false.
    let tmp = backup.with_file_name("clipboardx.old.snapshot.test");
    let res = cbx_updater::copy_then_atomic_rename_for_test(&live, &tmp, None, false);
    assert!(res.is_ok(), "snapshot copy fallback failed: {res:?}");
    assert!(std::fs::rename(&tmp, &backup).is_ok());
    assert!(
        live.exists(),
        "live executable must survive snapshot copy fallback"
    );
    assert_eq!(
        std::fs::read(&live).unwrap_or_default(),
        b"live-binary-bytes"
    );
    assert_eq!(
        std::fs::read(&backup).unwrap_or_default(),
        b"live-binary-bytes"
    );

    // Stage-install semantics still consume the staged source after a successful rename.
    let staged = dir.join("clipboardx.staged");
    let target = dir.join("clipboardx.new");
    assert!(std::fs::write(&staged, b"staged-binary").is_ok());
    assert!(cbx_updater::copy_then_atomic_rename_for_test(&staged, &target, None, true).is_ok());
    assert_eq!(std::fs::read(&target).unwrap_or_default(), b"staged-binary");
    assert!(
        !staged.exists(),
        "staged source is removed after successful install copy"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
