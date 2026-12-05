#![forbid(unsafe_code)]

//! pure-safe zero-telemetry updater (strictly zero `cfg(target_os)`):
//! - Ed25519 detached signature verification BEFORE downloading payload bytes.
//! - Single-pass streaming download + incremental SHA-256 computation (zero double disk read).
//! - RAII `PartFileGuard` guaranteeing 0 `.part` residue on both success and failure.
//! - Delegates OS-specific binary / `.app` / `$APPIMAGE` atomic swap to `cbx-plat-system`.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use cbx_model::{UpdateApplyResult, UpdateChannel, UpdateReleaseInfo, UpdaterError};
use cbx_plat_system::SystemPlatformBackend;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum permitted download size for a release archive or executable payload (256 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum permitted manifest or GitHub API JSON response size (1 MiB).
pub const MAX_MANIFEST_RESPONSE_BYTES: u64 = 1024 * 1024;
/// Embedded Ed25519 release signing public key (matches v0.x releases).
pub const DEFAULT_RELEASE_PUBLIC_KEY_HEX: &str =
    "e9e4a1f6212e897f9a3a435f4a50922f1c7cb97600720030b7bb20b278b2a58c";

static PART_SEQ: AtomicU64 = AtomicU64::new(1);

/// Signed per-platform asset descriptor inside `clipboardx-manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestAsset {
    pub url: String,
    pub sha256_hex: String,
    pub signature_hex: String,
}

/// Top-level Ed25519-signed release manifest (`clipboardx-manifest.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedUpdateManifest {
    pub schema_version: u32,
    pub version: String,
    pub channel: UpdateChannel,
    pub published_at: String,
    #[serde(default)]
    pub notes: String,
    pub assets: BTreeMap<String, ManifestAsset>,
}

/// Verified staged update artifact ready to be applied via `cbx-plat-system`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub release_url: String,
    pub staged_path: PathBuf,
    pub verified_sha256: String,
}

/// Strictly validates and sanitizes a release version token so staged artifact paths
/// can never escape `staging_dir` (`../`, `/`, `\`, control characters, or empty strings).
pub fn sanitize_version_token(version: &str) -> Result<String, UpdaterError> {
    let trimmed = version.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\n')
        || trimmed.contains('\r')
        || trimmed.contains('\0')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'+'))
    {
        return Err(UpdaterError::VerificationFailed);
    }
    Ok(trimmed.to_owned())
}

/// SemVer 2.0.0 pre-release identifier (numeric identifiers compare numerically, < alphanumeric).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreIdentifier {
    Numeric(u128),
    AlphaNumeric(String),
}

impl Ord for PreIdentifier {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Numeric(a), Self::Numeric(b)) => a.cmp(b),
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

/// Parsed SemVer 2.0.0 version (ignoring `+build` metadata per spec §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Vec<PreIdentifier>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                (false, false) => self.pre.cmp(&other.pre),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Parses a SemVer 2.0.0 string with optional leading `v`/`V` prefix.
pub fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core_and_pre = stripped.split('+').next()?;
    let (core, pre_str) = match core_and_pre.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (core_and_pre, None),
    };
    let mut nums = core.split('.');
    let major = nums.next()?.parse::<u64>().ok()?;
    let minor = nums.next()?.parse::<u64>().ok()?;
    let patch = nums.next()?.parse::<u64>().ok()?;
    if nums.next().is_some() {
        return None;
    }
    let mut pre = Vec::new();
    if let Some(p) = pre_str {
        if p.is_empty() {
            return None;
        }
        for seg in p.split('.') {
            if seg.is_empty() {
                return None;
            }
            if seg.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(n) = seg.parse::<u128>() {
                    pre.push(PreIdentifier::Numeric(n));
                } else {
                    pre.push(PreIdentifier::AlphaNumeric(seg.to_owned()));
                }
            } else {
                pre.push(PreIdentifier::AlphaNumeric(seg.to_owned()));
            }
        }
    }
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

/// Returns `true` iff `candidate` is strictly newer than `current` under SemVer 2.0.0 ordering.
pub fn is_newer_semver(candidate: &str, current: &str) -> bool {
    match (parse_semver(candidate), parse_semver(current)) {
        (Some(cand), Some(curr)) => cand > curr,
        _ => false,
    }
}

/// RAII temporary `.part` file guard guaranteeing zero `.part` files remain after staging.
pub struct PartFileGuard {
    path: PathBuf,
}

impl PartFileGuard {
    pub fn create_unique(staging_dir: &Path, version: &str) -> Result<Self, UpdaterError> {
        fs::create_dir_all(staging_dir)
            .map_err(|e| UpdaterError::Install(format!("create staging dir failed: {e}")))?;
        let clean = sanitize_version_token(version)?;
        let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = staging_dir.join(format!(
            "download-{clean}-{}-{seq}.part",
            std::process::id()
        ));
        Ok(Self { path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for PartFileGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Canonical signing payload verified by Ed25519 (`version\nplatform_key\nsha256_hex`).
pub fn canonical_asset_signing_bytes(
    version: &str,
    platform_key: &str,
    sha256_hex: &str,
) -> Vec<u8> {
    format!(
        "{}\n{}\n{}",
        version.trim(),
        platform_key.trim(),
        sha256_hex.trim().to_ascii_lowercase()
    )
    .into_bytes()
}

/// Verifies a hex-encoded Ed25519 signature against a hex-encoded 32-byte public key.
pub fn verify_ed25519_hex(
    public_key_hex: &str,
    message: &[u8],
    signature_hex: &str,
) -> Result<(), UpdaterError> {
    let key_bytes =
        hex::decode(public_key_hex.trim()).map_err(|_| UpdaterError::VerificationFailed)?;
    let key_arr: [u8; 32] = key_bytes
        .try_into()
        .map_err(|_| UpdaterError::VerificationFailed)?;
    let verifying =
        VerifyingKey::from_bytes(&key_arr).map_err(|_| UpdaterError::VerificationFailed)?;

    let sig_bytes =
        hex::decode(signature_hex.trim()).map_err(|_| UpdaterError::VerificationFailed)?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| UpdaterError::VerificationFailed)?;
    let signature = Signature::from_bytes(&sig_arr);
    verifying
        .verify(message, &signature)
        .map_err(|_| UpdaterError::VerificationFailed)
}

/// Classifies a semver tag (`v0.8.0-beta.1`, `v0.9.0-preview.2`, `v0.9.0-rc.1`) into its channel.
pub fn classify_version_channel(version: &str) -> UpdateChannel {
    let lower = version.trim().to_ascii_lowercase();
    if lower.contains("-alpha")
        || lower.contains("-beta")
        || lower.contains("-rc")
        || lower.contains("-preview")
    {
        UpdateChannel::Beta
    } else {
        UpdateChannel::Stable
    }
}

/// Streams bytes from `reader` to `dest_path` in a **single pass** while simultaneously
/// enforcing `max_bytes` and computing the lowercase hex SHA-256 digest.
pub fn stream_to_file_and_sha256<R: Read>(
    reader: &mut R,
    dest_path: &Path,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64),
) -> Result<String, UpdaterError> {
    let mut file = File::create(dest_path)
        .map_err(|e| UpdaterError::Install(format!("create download part failed: {e}")))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 32 * 1024];
    let mut written: u64 = 0;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| UpdaterError::Network(format!("stream download failed: {e}")))?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        if written > max_bytes {
            return Err(UpdaterError::Network(format!(
                "update payload exceeded {max_bytes} byte ceiling"
            )));
        }
        let slice = &buf[..n];
        hasher.update(slice);
        file.write_all(slice)
            .map_err(|e| UpdaterError::Install(format!("write download part failed: {e}")))?;
        on_progress(written);
    }
    file.sync_all()
        .map_err(|e| UpdaterError::Install(format!("flush download part failed: {e}")))?;
    Ok(hex::encode(hasher.finalize()))
}

/// Platform-agnostic updater orchestrator delegating OS swap operations to `cbx-plat-system`.
pub struct UpdateOrchestrator {
    system: Arc<dyn SystemPlatformBackend>,
    staging_dir: PathBuf,
    public_key_hex: String,
    platform_key: String,
}

impl UpdateOrchestrator {
    pub fn new(
        system: Arc<dyn SystemPlatformBackend>,
        staging_dir: PathBuf,
        platform_key: impl Into<String>,
    ) -> Self {
        Self {
            system,
            staging_dir,
            public_key_hex: DEFAULT_RELEASE_PUBLIC_KEY_HEX.to_owned(),
            platform_key: platform_key.into(),
        }
    }

    pub fn with_public_key_hex(mut self, key_hex: impl Into<String>) -> Self {
        self.public_key_hex = key_hex.into();
        self
    }

    /// Removes stale `.part` and superseded `staged-*` artifacts left in `staging_dir`.
    pub fn cleanup_stale_staging(&self) -> usize {
        let Ok(entries) = fs::read_dir(&self.staging_dir) else {
            return 0;
        };
        let mut removed = 0;
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.ends_with(".part") || name.starts_with("staged-") {
                if p.is_dir() {
                    if fs::remove_dir_all(&p).is_ok() {
                        removed += 1;
                    }
                } else if fs::remove_file(&p).is_ok() {
                    removed += 1;
                }
            }
        }
        removed
    }

    /// Rejects downgrade/replay attacks by enforcing strict SemVer monotonicity before staging.
    pub fn stage_if_newer<R: Read>(
        &self,
        current_version: &str,
        info: &UpdateReleaseInfo,
        reader: &mut R,
        on_progress: impl FnMut(u64),
    ) -> Result<StagedUpdate, UpdaterError> {
        if !is_newer_semver(&info.version, current_version) {
            return Err(UpdaterError::VerificationFailed);
        }
        self.stage_from_reader(info, reader, on_progress)
    }

    /// Verifies signature, streams payload once to `.part` with inline SHA-256, promotes to
    /// `staged-<version>`, and guarantees zero `.part` files remain on exit.
    pub fn stage_from_reader<R: Read>(
        &self,
        info: &UpdateReleaseInfo,
        reader: &mut R,
        on_progress: impl FnMut(u64),
    ) -> Result<StagedUpdate, UpdaterError> {
        let clean_version = sanitize_version_token(&info.version)?;
        let canonical =
            canonical_asset_signing_bytes(&clean_version, &self.platform_key, &info.sha256_hex);
        verify_ed25519_hex(&self.public_key_hex, &canonical, &info.signature_hex)?;

        let part_guard = PartFileGuard::create_unique(&self.staging_dir, &clean_version)?;
        let actual_sha = stream_to_file_and_sha256(
            reader,
            part_guard.path(),
            MAX_UPDATE_ARCHIVE_BYTES,
            on_progress,
        )?;
        if !actual_sha.eq_ignore_ascii_case(info.sha256_hex.trim()) {
            return Err(UpdaterError::VerificationFailed);
        }

        let staged_path = self.staging_dir.join(format!("staged-{clean_version}.bin"));
        fs::copy(part_guard.path(), &staged_path)
            .map_err(|e| UpdaterError::Install(format!("promote staged payload failed: {e}")))?;
        // Dropping `part_guard` deletes `.part` immediately so staging_dir has 0 `.part` residue.
        drop(part_guard);

        Ok(StagedUpdate {
            version: clean_version,
            release_url: info.release_url.clone(),
            staged_path,
            verified_sha256: actual_sha,
        })
    }

    pub fn apply_staged(
        &self,
        staged: &StagedUpdate,
        current_exe: &Path,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        self.system
            .apply_verified_update(&staged.staged_path, current_exe, &staged.release_url)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use cbx_model::{
        NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError, SecretStorePolicy,
        SelfUpdateStrategy,
    };
    use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard};
    use ed25519_dalek::{Signer, SigningKey};
    use zeroize::Zeroizing;

    use super::*;

    struct DummySys;
    impl SystemPlatformBackend for DummySys {
        fn detect_capabilities(&self) -> PlatformCapabilities {
            PlatformCapabilities::windows_desktop()
        }
        fn probe_secret_policy(&self) -> SecretStorePolicy {
            SecretStorePolicy::OsKeyring
        }
        fn read_keyring_secret(
            &self,
            _: &str,
            _: &str,
        ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
            Ok(None)
        }
        fn write_keyring_secret(&self, _: &str, _: &str, _: &[u8]) -> Result<(), PlatformError> {
            Ok(())
        }
        fn delete_keyring_secret(&self, _: &str, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn subscribe_power_events(
            &self,
            _: PowerEventCallback,
        ) -> Result<PowerSubscriptionGuard, PlatformError> {
            Ok(PowerSubscriptionGuard::noop())
        }
        fn probe_native_ocr(&self) -> NativeOcrAvailability {
            NativeOcrAvailability::Unsupported {
                reason: Arc::from("test"),
            }
        }
        fn run_native_ocr_png(&self, _: &[u8], _: Option<&str>) -> Result<String, OcrError> {
            Err(OcrError::Unavailable("test".to_owned()))
        }
        fn detect_update_strategy(&self, _: &Path) -> SelfUpdateStrategy {
            SelfUpdateStrategy::AtomicBinarySwap
        }
        fn apply_verified_update(
            &self,
            _: &Path,
            _: &Path,
            _: &str,
        ) -> Result<UpdateApplyResult, UpdaterError> {
            Ok(UpdateApplyResult::RestartRequired {
                strategy: SelfUpdateStrategy::AtomicBinarySwap,
            })
        }
        fn atomic_swap_directories(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            Ok(())
        }
        fn show_native_confirm_dialog(&self, _: &str, _: &str, _: &str) -> std::io::Result<bool> {
            Ok(true)
        }
        fn show_fatal_startup_dialog(&self, _: &str, _: &str, _: &Path) {}
        fn open_external_url(&self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn reveal_file_in_os(&self, _: &str) -> Result<(), PlatformError> {
            Ok(())
        }
        fn local_utc_offset_seconds(&self) -> i32 {
            0
        }
        fn trim_process_working_set(&self) {}
    }

    #[test]
    fn single_pass_staging_verifies_ed25519_and_leaves_zero_part_files() {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let pub_hex = hex::encode(signing.verifying_key().to_bytes());
        let payload = b"clipboardx-v2-release-binary-payload";
        let sha = hex::encode(Sha256::digest(payload));
        let msg = canonical_asset_signing_bytes("0.9.0-preview.1", "windows-x86_64", &sha);
        let sig_hex = hex::encode(signing.sign(&msg).to_bytes());

        let staging = std::env::temp_dir().join(format!("cbx-upd-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&staging);
        let orch = UpdateOrchestrator::new(Arc::new(DummySys), staging.clone(), "windows-x86_64")
            .with_public_key_hex(pub_hex);

        let info = UpdateReleaseInfo {
            version: "0.9.0-preview.1".to_owned(),
            published_at: "2026-12-05T10:00:00Z".to_owned(),
            release_url: "https://github.com/GXSZone/ClipboardX/releases/tag/v0.9.0-preview.1"
                .to_owned(),
            notes: String::new(),
            download_url: "https://example.com/bin".to_owned(),
            sha256_hex: sha.clone(),
            signature_hex: sig_hex,
        };
        assert_eq!(classify_version_channel(&info.version), UpdateChannel::Beta);

        let mut reader = Cursor::new(payload.as_slice());
        let staged = orch.stage_from_reader(&info, &mut reader, |_| {}).ok();
        assert!(staged.is_some());

        // Assert zero `.part` files remain in staging_dir.
        let part_count = fs::read_dir(&staging)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .count();
        assert_eq!(part_count, 0, "staging_dir must retain 0 .part files");
        let _ = fs::remove_dir_all(&staging);
    }
}
