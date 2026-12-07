//! Signed release manifest schema, Ed25519 verification, and SemVer 2.0.0 comparison.

use std::collections::BTreeMap;

use cbx_model::{UpdateChannel, UpdaterError};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Canonical manifest filename attached to each signed GitHub Release.
pub const RELEASE_MANIFEST_ASSET_NAME: &str = "clipboardx-manifest.json";

/// Official ClipboardX Ed25519 release verifying key (32-byte hex).
/// Override via `GitHubUpdateClient::with_public_key_hex` in custom forks or tests.
pub const DEFAULT_RELEASE_PUBLIC_KEY_HEX: &str =
    "ecc85dfdfcafe953e81df29f703af4a11143afeaefbc3a88b19664188bfb7079";

/// Platform-specific binary artifact metadata inside a signed release manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestAsset {
    pub url: String,
    pub sha256_hex: String,
    pub signature_hex: String,
    pub size_bytes: u64,
}

/// Top-level release manifest parsed from `clipboardx-manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedUpdateManifest {
    pub schema_version: u32,
    pub version: String,
    pub channel: UpdateChannel,
    pub published_at: String,
    pub notes: String,
    pub assets: BTreeMap<String, ManifestAsset>,
}

/// Builds the deterministic canonical message signed by Ed25519 for each release asset.
pub fn canonical_asset_signing_bytes(version: &str, platform: &str, sha256_hex: &str) -> Vec<u8> {
    format!(
        "clipboardx-release-v1:{}:{}:{}",
        version.trim(),
        platform.trim(),
        sha256_hex.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

/// Verifies an Ed25519 detached signature over `message` using hex-encoded key and signature.
pub fn verify_ed25519_hex(
    verifying_key_hex: &str,
    message: &[u8],
    signature_hex: &str,
) -> Result<(), UpdaterError> {
    let key_bytes =
        hex::decode(verifying_key_hex.trim()).map_err(|_| UpdaterError::VerificationFailed)?;
    let key_array: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| UpdaterError::VerificationFailed)?;
    let verifying_key =
        VerifyingKey::from_bytes(&key_array).map_err(|_| UpdaterError::VerificationFailed)?;

    let sig_bytes =
        hex::decode(signature_hex.trim()).map_err(|_| UpdaterError::VerificationFailed)?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdaterError::VerificationFailed)?;
    let signature = Signature::from_bytes(&sig_array);

    verifying_key
        .verify(message, &signature)
        .map_err(|_| UpdaterError::VerificationFailed)
}

/// Returns the canonical platform-architecture key used in [`SignedUpdateManifest::assets`].
pub fn current_platform_key() -> &'static str {
    cbx_model::current_release_platform_key().unwrap_or("unknown")
}

/// Parses a SemVer string such as `0.1.0`, `v0.2.1`, or `0.2.0-beta.1` and returns whether
/// `candidate` is strictly newer than `current`.
pub fn is_newer_semver(current: &str, candidate: &str) -> bool {
    let Some(cur) = ParsedSemver::parse(current) else {
        return false;
    };
    let Some(cand) = ParsedSemver::parse(candidate) else {
        return false;
    };
    cand > cur
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PreIdentifier {
    /// Pure ASCII numeric identifier with leading zeros stripped (`"0"` normalized to `""`).
    Numeric(String),
    AlphaNumeric(String),
}

impl PreIdentifier {
    fn parse(segment: &str) -> Option<Self> {
        if !is_valid_semver_ident(segment) {
            return None;
        }
        if segment.bytes().all(|b| b.is_ascii_digit()) {
            Some(Self::Numeric(segment.trim_start_matches('0').to_owned()))
        } else {
            Some(Self::AlphaNumeric(segment.to_owned()))
        }
    }
}

impl Ord for PreIdentifier {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
            (Self::Numeric(_), Self::AlphaNumeric(_)) => std::cmp::Ordering::Less,
            (Self::AlphaNumeric(_), Self::Numeric(_)) => std::cmp::Ordering::Greater,
            (Self::AlphaNumeric(a), Self::AlphaNumeric(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreIdentifier {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

fn is_valid_semver_ident(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn parse_core_component(part: &str) -> Option<u64> {
    if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse::<u64>().ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedSemver {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<Vec<PreIdentifier>>,
}

impl ParsedSemver {
    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        let without_v = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);

        let without_build = match without_v.split_once('+') {
            Some((before, build)) => {
                if build.split('.').any(|seg| !is_valid_semver_ident(seg)) {
                    return None;
                }
                before
            }
            None => without_v,
        };

        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => {
                let mut idents = Vec::new();
                for seg in p.split('.') {
                    idents.push(PreIdentifier::parse(seg)?);
                }
                (c, Some(idents))
            }
            None => (without_build, None),
        };
        let mut parts = core.split('.');
        let major = parse_core_component(parts.next()?)?;
        let minor = parse_core_component(parts.next()?)?;
        let patch = parse_core_component(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
            pre,
        })
    }
}

impl Ord for ParsedSemver {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => std::cmp::Ordering::Equal,
                // Stable release takes precedence over pre-release with the same numeric version.
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for ParsedSemver {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    #[test]
    fn semver_ordering_handles_stable_and_prerelease() {
        assert!(is_newer_semver("0.1.0", "v0.1.1"));
        assert!(is_newer_semver("0.1.0-beta.1", "0.1.0"));
        assert!(is_newer_semver("0.1.0-beta.1", "0.1.0-beta.2"));
        assert!(!is_newer_semver("0.2.0", "0.1.9"));
        assert!(!is_newer_semver("0.2.0", "0.2.0"));
        assert!(!is_newer_semver("invalid", "0.2.0"));
    }

    #[test]
    fn semver_prerelease_follows_semver_2_0_0_precedence() {
        assert!(is_newer_semver("0.2.0-beta.2", "0.2.0-beta.10"));
        assert!(!is_newer_semver("0.2.0-beta.10", "0.2.0-beta.2"));

        assert!(is_newer_semver("1.0.0-alpha.1", "1.0.0-alpha.beta"));
        assert!(!is_newer_semver("1.0.0-alpha.beta", "1.0.0-alpha.1"));

        assert!(is_newer_semver("1.0.0-rc.1", "1.0.0"));
        assert!(!is_newer_semver("1.0.0", "1.0.0-rc.1"));

        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for pair in ordered.windows(2) {
            assert!(
                is_newer_semver(pair[0], pair[1]),
                "expected {} < {}",
                pair[0],
                pair[1]
            );
            assert!(
                !is_newer_semver(pair[1], pair[0]),
                "expected {} not < {}",
                pair[1],
                pair[0]
            );
        }

        assert!(is_newer_semver(
            "1.0.0-beta.9999999999999999999999999999999999999999",
            "1.0.0-beta.10000000000000000000000000000000000000000"
        ));

        assert!(!is_newer_semver("1.0.0+build.1", "1.0.0+build.2"));
        assert!(is_newer_semver(
            "0.2.0-beta.2+sha.111",
            "0.2.0-beta.10+sha.222"
        ));
        assert!(!is_newer_semver("1.0.0-", "1.0.0"));
        assert!(!is_newer_semver("1.0.0-alpha..1", "1.0.0"));
    }

    #[test]
    fn ed25519_signature_verification_rejects_tampering_and_resolves_platform_key() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let sha = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        let msg = canonical_asset_signing_bytes("0.2.0", "windows-x86_64", sha);
        let sig_hex = hex::encode(signing_key.sign(&msg).to_bytes());

        assert!(verify_ed25519_hex(&verifying_hex, &msg, &sig_hex).is_ok());

        let tampered = canonical_asset_signing_bytes("0.2.1", "windows-x86_64", sha);
        assert!(matches!(
            verify_ed25519_hex(&verifying_hex, &tampered, &sig_hex),
            Err(UpdaterError::VerificationFailed)
        ));

        let key = current_platform_key();
        assert!(!key.is_empty());
    }
}
