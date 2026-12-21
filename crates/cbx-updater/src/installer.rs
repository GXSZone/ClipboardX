//! Streaming Ed25519 + SHA-256 verified release downloads and atomic binary replacement.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use cbx_model::{UpdateReleaseInfo, UpdaterError};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

#[cfg(feature = "network")]
use crate::http::send_get_with_fallback;
use crate::macos_bundle::StagedBundle;
use crate::manifest::{canonical_asset_signing_bytes, verify_ed25519_hex};

/// Maximum permitted download size for a release archive or raw executable payload (256 MiB).
pub const MAX_UPDATE_ARCHIVE_BYTES: u64 = 256 * 1024 * 1024;

/// Maximum permitted uncompressed size for an executable extracted from a release ZIP (256 MiB).
pub const MAX_EXTRACTED_BINARY_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
enum StagedPayload {
    Executable(PathBuf),
    MacAppBundle(Arc<StagedBundle>),
    LinuxDualBinaryPair {
        staging_root: PathBuf,
        primary_binary: PathBuf,
        daemon_binary: PathBuf,
    },
}

/// Opaque, platform-neutral handle representing a downloaded and cryptographically verified
/// update payload ready to be applied via [`crate::apply_staged_update`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    version: String,
    release_url: String,
    locale: Option<String>,
    payload: StagedPayload,
}

impl StagedUpdate {
    /// Returns the verified target version advertised by the signed manifest.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Returns the official release webpage URL associated with this staged update.
    pub fn release_url(&self) -> &str {
        &self.release_url
    }

    /// Returns the on-disk path of the staged artifact (executable, AppImage, dual-binary staging
    /// root directory, or `.app` bundle).
    pub fn staged_path(&self) -> &Path {
        match &self.payload {
            StagedPayload::Executable(path) => path.as_path(),
            StagedPayload::MacAppBundle(bundle) => bundle.path(),
            StagedPayload::LinuxDualBinaryPair { staging_root, .. } => staging_root.as_path(),
        }
    }

    /// Attaches an optional UI locale code (e.g. `"zh-CN"` / `"en-US"`) for native recovery prompts.
    pub fn with_locale(mut self, locale: impl Into<String>) -> Self {
        let loc = locale.into();
        self.locale = if loc.trim().is_empty() {
            None
        } else {
            Some(loc)
        };
        self
    }

    pub(crate) fn locale(&self) -> Option<&str> {
        self.locale.as_deref()
    }

    pub(crate) fn executable_path(&self) -> Option<&Path> {
        match &self.payload {
            StagedPayload::Executable(path) => Some(path.as_path()),
            StagedPayload::MacAppBundle(_) | StagedPayload::LinuxDualBinaryPair { .. } => None,
        }
    }

    pub(crate) fn macos_bundle(&self) -> Option<Arc<StagedBundle>> {
        match &self.payload {
            StagedPayload::MacAppBundle(bundle) => Some(Arc::clone(bundle)),
            StagedPayload::Executable(_) | StagedPayload::LinuxDualBinaryPair { .. } => None,
        }
    }

    pub(crate) fn dual_binary_pair(&self) -> Option<(&Path, &Path)> {
        match &self.payload {
            StagedPayload::LinuxDualBinaryPair {
                primary_binary,
                daemon_binary,
                ..
            } => Some((primary_binary.as_path(), daemon_binary.as_path())),
            StagedPayload::Executable(_) | StagedPayload::MacAppBundle(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn from_executable_for_test(
        version: impl Into<String>,
        release_url: impl Into<String>,
        path: PathBuf,
    ) -> Self {
        Self {
            version: version.into(),
            release_url: release_url.into(),
            locale: None,
            payload: StagedPayload::Executable(path),
        }
    }

    #[cfg(test)]
    pub(crate) fn from_dual_pair_for_test(
        version: impl Into<String>,
        release_url: impl Into<String>,
        staging_root: PathBuf,
        primary_binary: PathBuf,
        daemon_binary: PathBuf,
    ) -> Self {
        Self {
            version: version.into(),
            release_url: release_url.into(),
            locale: None,
            payload: StagedPayload::LinuxDualBinaryPair {
                staging_root,
                primary_binary,
                daemon_binary,
            },
        }
    }
}

/// Downloads a release artifact over HTTPS, verifies Ed25519 signature first, computes SHA-256
/// while streaming, and stages the verified executable or application bundle.
#[cfg(feature = "network")]
pub fn download_and_verify_release(
    info: &UpdateReleaseInfo,
    staging_dir: &Path,
    public_key_hex: &str,
    platform_key: &str,
    current_exe: &Path,
) -> Result<StagedUpdate, UpdaterError> {
    download_and_verify_release_with_progress(
        info,
        staging_dir,
        public_key_hex,
        platform_key,
        current_exe,
        |_, _| {},
    )
}

/// Downloads a release artifact over HTTPS while streaming `(downloaded_bytes, total_bytes)`
/// progress updates: verifies the Ed25519 manifest signature before network I/O, hashes the
/// payload in a single streaming pass, commits to disk only after SHA-256 verification succeeds,
/// and stages the final installation payload.
#[cfg(feature = "network")]
pub fn download_and_verify_release_with_progress(
    info: &UpdateReleaseInfo,
    staging_dir: &Path,
    public_key_hex: &str,
    platform_key: &str,
    current_exe: &Path,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<StagedUpdate, UpdaterError> {
    if !info
        .download_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://")
    {
        return Err(UpdaterError::Network(
            "release download URL must use https://".to_owned(),
        ));
    }

    // Verify detached Ed25519 signature over the canonical asset digest before downloading bytes.
    let canonical = canonical_asset_signing_bytes(&info.version, platform_key, &info.sha256_hex);
    verify_ed25519_hex(public_key_hex, &canonical, &info.signature_hex)?;

    fs::create_dir_all(staging_dir).map_err(|err| UpdaterError::Install(err.to_string()))?;

    let unverified_part = unique_part_path(staging_dir, &info.version);
    let verified_archive = unique_verified_archive_path(staging_dir, &info.version);

    let mut response = send_get_with_fallback(
        Duration::from_secs(120),
        "ClipboardX-Updater",
        &info.download_url,
        None,
    )?;

    let total_bytes = response.body().content_length();
    let mut reader = response.body_mut().as_reader();
    stream_download_and_verify_sha256_with_limit(
        &mut reader,
        &unverified_part,
        &verified_archive,
        &info.sha256_hex,
        total_bytes,
        MAX_UPDATE_ARCHIVE_BYTES,
        on_progress,
    )?;

    let staged_res = stage_verified_artifact(
        &verified_archive,
        info,
        staging_dir,
        platform_key,
        current_exe,
    );
    let _ = fs::remove_file(&verified_archive);
    staged_res
}

/// Verifies an already-downloaded artifact with Ed25519 and SHA-256 before staging its
/// platform-specific installation unit.
pub fn verify_staged_file(
    artifact_path: &Path,
    info: &UpdateReleaseInfo,
    staging_dir: &Path,
    public_key_hex: &str,
    platform_key: &str,
    current_exe: &Path,
) -> Result<StagedUpdate, UpdaterError> {
    let canonical = canonical_asset_signing_bytes(&info.version, platform_key, &info.sha256_hex);
    verify_ed25519_hex(public_key_hex, &canonical, &info.signature_hex)?;

    let actual_sha = compute_file_sha256(artifact_path)?;
    if !actual_sha.eq_ignore_ascii_case(info.sha256_hex.trim()) {
        let _ = fs::remove_file(artifact_path);
        return Err(UpdaterError::VerificationFailed);
    }

    stage_verified_artifact(artifact_path, info, staging_dir, platform_key, current_exe)
}

const OLE2_COMPOUND_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Returns `true` when `path` begins with the OLE2 compound document header used by `.msi` files.
pub fn has_msi_ole2_magic(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut header = [0u8; 8];
    file.read_exact(&mut header).is_ok() && header == OLE2_COMPOUND_MAGIC
}

/// Returns `true` when a downloaded Windows artifact is an MSI installer package based on file
/// extension, download URL path suffix, or OLE2 compound document magic bytes.
pub fn is_windows_msi_artifact(artifact_path: &Path, download_url: &str) -> bool {
    if artifact_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
    {
        return true;
    }
    let url_path = download_url
        .split(['?', '#'])
        .next()
        .unwrap_or(download_url)
        .trim();
    if url_path.to_ascii_lowercase().ends_with(".msi") {
        return true;
    }
    has_msi_ole2_magic(artifact_path)
}

fn stage_verified_artifact(
    artifact_path: &Path,
    info: &UpdateReleaseInfo,
    staging_dir: &Path,
    platform_key: &str,
    current_exe: &Path,
) -> Result<StagedUpdate, UpdaterError> {
    if matches!(platform_key, "macos-aarch64" | "macos-x86_64") {
        let bundle = crate::macos_bundle::stage_bundle(artifact_path, current_exe, &info.version)?;
        return Ok(StagedUpdate {
            version: info.version.clone(),
            release_url: info.release_url.clone(),
            locale: None,
            payload: StagedPayload::MacAppBundle(bundle),
        });
    }

    if platform_key.ends_with("-tarball") {
        let (primary_target, daemon_target) =
            crate::lifecycle::sibling_dual_binary_pair(current_exe).ok_or_else(|| {
                UpdaterError::Install(
                    "cannot derive dual-binary filenames from current executable path".to_owned(),
                )
            })?;
        let primary_name = primary_target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| UpdaterError::Install("missing primary binary name".to_owned()))?;
        let daemon_name = daemon_target
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| UpdaterError::Install("missing daemon binary name".to_owned()))?;
        let (staging_root, primary_binary, daemon_binary) =
            crate::dual_tar::stage_dual_binary_tarball(
                artifact_path,
                staging_dir,
                &info.version,
                primary_name,
                daemon_name,
            )?;
        let staged = StagedUpdate {
            version: info.version.clone(),
            release_url: info.release_url.clone(),
            locale: None,
            payload: StagedPayload::LinuxDualBinaryPair {
                staging_root,
                primary_binary,
                daemon_binary,
            },
        };
        mark_staged_update_protected(staging_dir, &staged);
        return Ok(staged);
    }

    let executable_name = current_exe
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| UpdaterError::Install("missing current executable name".to_owned()))?;
    fs::create_dir_all(staging_dir).map_err(|err| UpdaterError::Install(err.to_string()))?;

    let is_zip = is_zip_archive(artifact_path)?;
    let is_win_msi = platform_key.starts_with("windows-")
        && !is_zip
        && is_windows_msi_artifact(artifact_path, &info.download_url);
    let staged_name = if is_win_msi {
        "clipboardx-installer.msi"
    } else {
        executable_name
    };
    let staged_binary = unique_staged_binary_path(staging_dir, &info.version, staged_name);
    let _ = fs::remove_file(&staged_binary);

    if is_zip {
        extract_binary_from_zip(artifact_path, executable_name, &staged_binary)?;
    } else {
        fs::copy(artifact_path, &staged_binary)
            .map_err(|err| UpdaterError::Install(err.to_string()))?;
    }

    if !is_win_msi {
        ensure_executable_permissions(&staged_binary, None)?;
    }
    let staged = StagedUpdate {
        version: info.version.clone(),
        release_url: info.release_url.clone(),
        locale: None,
        payload: StagedPayload::Executable(staged_binary),
    };
    mark_staged_update_protected(staging_dir, &staged);
    Ok(staged)
}

/// Atomically replaces `target_binary` with `staged_binary`, preserving a `.old` backup,
/// applying Unix executable permission bits *before* moving the replacement into place,
/// and reporting explicit rollback status when replacement fails.
pub fn apply_atomic_binary_replacement(
    staged_binary: &Path,
    target_binary: &Path,
) -> Result<PathBuf, UpdaterError> {
    let meta = fs::metadata(staged_binary)
        .map_err(|err| UpdaterError::Install(format!("staged binary inaccessible: {err}")))?;
    if meta.len() == 0 {
        return Err(UpdaterError::Install("staged binary is empty".to_owned()));
    }
    let target_is_msi = target_binary
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"));
    if !target_is_msi && has_msi_ole2_magic(staged_binary) {
        return Err(UpdaterError::Install(
            "refusing to overwrite executable binary with an MSI installer package".to_owned(),
        ));
    }

    let original_mode = existing_unix_mode(target_binary);
    let backup_path = backup_path_for(target_binary);

    apply_atomic_binary_replacement_with_ops(
        staged_binary,
        target_binary,
        &backup_path,
        original_mode,
        || target_binary.exists(),
        ensure_executable_permissions,
        snapshot_live_binary_to_backup,
        |staged, target, mode| match fs::rename(staged, target) {
            Ok(()) => Ok(()),
            Err(_) => copy_then_atomic_rename(staged, target, mode),
        },
        |backup, target| fs::rename(backup, target),
    )?;
    Ok(backup_path)
}

/// Snapshots the live executable to its `.old` backup without unlinking or moving the live path.
/// Prefers a zero-copy hard link; falls back to an atomic copy when the filesystem cannot link.
fn snapshot_live_binary_to_backup(live: &Path, backup: &Path) -> std::io::Result<()> {
    let tmp = backup.with_file_name(format!(
        "{}.snapshot.{}",
        backup.file_name().and_then(|n| n.to_str()).unwrap_or("old"),
        std::process::id()
    ));
    let _ = fs::remove_file(&tmp);
    if fs::hard_link(live, &tmp).is_err() {
        // Snapshot semantics: never unlink the live executable when the copy fallback runs.
        copy_then_atomic_rename_inner(live, &tmp, existing_unix_mode(live), false)?;
    }
    let _ = fs::remove_file(backup);
    fs::rename(&tmp, backup)
}

#[expect(
    clippy::too_many_arguments,
    reason = "dependency-injected file operations enable deterministic cross-platform fault-injection tests for rollback paths"
)]
fn apply_atomic_binary_replacement_with_ops(
    staged_binary: &Path,
    target_binary: &Path,
    backup_path: &Path,
    original_mode: Option<u32>,
    target_exists: impl Fn() -> bool,
    mut prepare_permissions: impl FnMut(&Path, Option<u32>) -> Result<(), UpdaterError>,
    mut stage_backup: impl FnMut(&Path, &Path) -> std::io::Result<()>,
    mut install_replacement: impl FnMut(&Path, &Path, Option<u32>) -> std::io::Result<()>,
    mut restore_backup: impl FnMut(&Path, &Path) -> std::io::Result<()>,
) -> Result<(), UpdaterError> {
    // Apply executable permissions to the staged file BEFORE touching the live target so a
    // permission failure never leaves the live installation displaced without rollback.
    prepare_permissions(staged_binary, original_mode)?;

    let had_target = target_exists();
    if had_target {
        stage_backup(target_binary, backup_path).map_err(|err| {
            UpdaterError::Install(format!(
                "cannot move current executable aside (check folder write permissions): {err}"
            ))
        })?;
    }

    if let Err(err) = install_replacement(staged_binary, target_binary, original_mode) {
        if had_target {
            return match restore_backup(backup_path, target_binary) {
                Ok(()) => Err(UpdaterError::Install(format!(
                    "failed to install updated binary (restored previous executable): {err}"
                ))),
                Err(rb_err) => Err(UpdaterError::Install(format!(
                    "failed to install updated binary ({err}); rollback from {} also failed ({rb_err}) — previous executable remains at backup path",
                    backup_path.display()
                ))),
            };
        }
        return Err(UpdaterError::Install(format!(
            "failed to install updated binary: {err}"
        )));
    }

    Ok(())
}

/// Cleans up leftover `.old` executable backups from a prior successful restart update.
pub fn cleanup_stale_backup(current_exe: &Path) {
    let backup = backup_path_for(current_exe);
    if backup.exists() {
        let _ = fs::remove_file(backup);
    }
}

const ACTIVE_STAGED_UPDATE_MARKER: &str = ".active-staged-update.json";

#[derive(serde::Serialize, serde::Deserialize)]
struct ActiveStagedMarker {
    entries: Vec<String>,
}

fn top_level_entry_name_under(updates_dir: &Path, staged_path: &Path) -> Option<String> {
    let rel = staged_path.strip_prefix(updates_dir).ok()?;
    let first = rel.components().next()?;
    first.as_os_str().to_str().map(str::to_owned)
}

/// Records the staged update's top-level entry under `updates_dir` so periodic hourly cache
/// pruning never deletes an artifact currently awaiting user restart confirmation.
pub fn mark_staged_update_protected(updates_dir: &Path, staged: &StagedUpdate) {
    let Some(entry_name) = top_level_entry_name_under(updates_dir, staged.staged_path()) else {
        return;
    };
    let marker_path = updates_dir.join(ACTIVE_STAGED_UPDATE_MARKER);
    let mut entries = load_protected_staging_entries(updates_dir);
    if !entries.contains(&entry_name) {
        entries.push(entry_name);
    }
    let payload = ActiveStagedMarker { entries };
    if let Ok(raw) = serde_json::to_vec(&payload) {
        let _ = fs::create_dir_all(updates_dir);
        let tmp = updates_dir.join(format!(
            ".{ACTIVE_STAGED_UPDATE_MARKER}.{}.tmp",
            std::process::id()
        ));
        if fs::write(&tmp, raw).is_ok() {
            if fs::rename(&tmp, &marker_path).is_err() {
                let _ = fs::remove_file(&marker_path);
                let _ = fs::rename(&tmp, &marker_path);
            }
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// Clears the active staged-update protection marker under `updates_dir`.
pub fn clear_staged_update_protection(updates_dir: &Path) {
    let _ = fs::remove_file(updates_dir.join(ACTIVE_STAGED_UPDATE_MARKER));
}

fn load_protected_staging_entries(updates_dir: &Path) -> Vec<String> {
    let marker_path = updates_dir.join(ACTIVE_STAGED_UPDATE_MARKER);
    let Ok(bytes) = fs::read(&marker_path) else {
        return Vec::new();
    };
    serde_json::from_slice::<ActiveStagedMarker>(&bytes)
        .map(|marker| marker.entries)
        .unwrap_or_default()
}

fn is_updater_staging_entry(name: &str) -> bool {
    (name.starts_with(".unverified-release-") && name.ends_with(".part"))
        || (name.starts_with("verified-release-") && name.ends_with(".bin"))
        || name.starts_with("staged-")
        || name.starts_with(".clipboardx-update-probe-")
}

/// Removes abandoned updater staging files and subdirectories under `updates_dir` whose
/// modification time is at least `min_age` old (or all managed staging entries when `min_age`
/// is zero, such as during cold startup before any download starts).
///
/// Unrelated user files in `updates_dir` are never touched, symlinks are never traversed,
/// and entries pinned by [`mark_staged_update_protected`] are spared whenever `min_age` is non-zero.
/// Returns the number of stale staging entries removed.
pub fn prune_stale_updates_dir(updates_dir: &Path, min_age: Duration) -> usize {
    prune_stale_updates_dir_at(updates_dir, min_age, SystemTime::now())
}

fn prune_stale_updates_dir_at(updates_dir: &Path, min_age: Duration, now: SystemTime) -> usize {
    if min_age.is_zero() {
        clear_staged_update_protection(updates_dir);
    }
    let protected = if min_age.is_zero() {
        Vec::new()
    } else {
        load_protected_staging_entries(updates_dir)
    };
    let Ok(entries) = fs::read_dir(updates_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_updater_staging_entry(&name) {
            continue;
        }
        if protected.iter().any(|entry_name| entry_name == &name) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !min_age.is_zero() {
            let expired = meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age >= min_age);
            if !expired {
                continue;
            }
        }
        let ok = if meta.file_type().is_symlink() || meta.is_file() {
            fs::remove_file(&path).is_ok()
        } else if meta.is_dir() {
            fs::remove_dir_all(&path).is_ok()
        } else {
            false
        };
        if ok {
            removed = removed.saturating_add(1);
        }
    }
    removed
}

/// Checks whether the installation directory permits in-app self-update.
pub fn can_self_update_directory(exe_path: &Path) -> bool {
    crate::lifecycle::detect_self_update_strategy_for(exe_path).supports_in_app_update()
}

/// Probes whether `dir` currently accepts file creation by the running user.
pub(crate) fn is_directory_writable(dir: &Path) -> bool {
    let (pid, seq) = next_temp_id();
    let probe = dir.join(format!(".clipboardx-update-probe-{pid}-{seq}"));
    match File::create_new(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(probe);
            true
        }
        Err(_) => false,
    }
}

pub(crate) fn next_temp_id() -> (u32, u64) {
    static NEXT_TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    (
        std::process::id(),
        NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed),
    )
}

#[cfg(any(feature = "network", test))]
fn unique_part_path(staging_dir: &Path, version: &str) -> PathBuf {
    let (pid, seq) = next_temp_id();
    staging_dir.join(format!(
        ".unverified-release-{}-{pid}-{seq}.part",
        sanitize_tag(version)
    ))
}

#[cfg(any(feature = "network", test))]
fn unique_verified_archive_path(staging_dir: &Path, version: &str) -> PathBuf {
    let (pid, seq) = next_temp_id();
    staging_dir.join(format!(
        "verified-release-{}-{pid}-{seq}.bin",
        sanitize_tag(version)
    ))
}

fn unique_staged_binary_path(staging_dir: &Path, version: &str, executable_name: &str) -> PathBuf {
    let (pid, seq) = next_temp_id();
    staging_dir.join(format!(
        "staged-{}-{pid}-{seq}-{executable_name}",
        sanitize_tag(version)
    ))
}

fn unique_temp_target_path(target_binary: &Path) -> PathBuf {
    let name = target_binary
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("clipboardx-app");
    let (pid, seq) = next_temp_id();
    target_binary.with_file_name(format!(".{name}.new-{pid}-{seq}"))
}

#[cfg(any(feature = "network", test))]
fn stream_download_and_verify_sha256_with_limit<R: Read>(
    reader: &mut R,
    unverified_part_path: &Path,
    verified_output_path: &Path,
    expected_sha256_hex: &str,
    declared_content_length: Option<u64>,
    max_bytes: u64,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, UpdaterError> {
    if let Some(len) = declared_content_length
        && len > max_bytes
    {
        let _ = fs::remove_file(unverified_part_path);
        return Err(UpdaterError::Network(format!(
            "release archive size ({len} bytes) exceeds maximum allowed limit ({max_bytes} bytes)"
        )));
    }

    let _ = fs::remove_file(unverified_part_path);
    let _ = fs::remove_file(verified_output_path);
    let mut out =
        File::create(unverified_part_path).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    let mut downloaded = 0u64;

    loop {
        let read = match reader.read(&mut buf) {
            Ok(n) => n,
            Err(err) => {
                drop(out);
                let _ = fs::remove_file(unverified_part_path);
                return Err(UpdaterError::Network(err.to_string()));
            }
        };
        if read == 0 {
            break;
        }
        let next_downloaded = downloaded.saturating_add(read as u64);
        if next_downloaded > max_bytes {
            drop(out);
            let _ = fs::remove_file(unverified_part_path);
            return Err(UpdaterError::Network(format!(
                "release archive download exceeded maximum allowed limit ({max_bytes} bytes)"
            )));
        }
        hasher.update(&buf[..read]);
        if let Err(err) = out.write_all(&buf[..read]) {
            drop(out);
            let _ = fs::remove_file(unverified_part_path);
            return Err(UpdaterError::Install(err.to_string()));
        }
        downloaded = next_downloaded;
        on_progress(downloaded, declared_content_length);
    }

    if let Err(err) = out.flush().and_then(|()| out.sync_all()) {
        drop(out);
        let _ = fs::remove_file(unverified_part_path);
        return Err(UpdaterError::Install(err.to_string()));
    }
    drop(out);

    let actual_sha = hex::encode(hasher.finalize());
    if !actual_sha.eq_ignore_ascii_case(expected_sha256_hex.trim()) {
        let _ = fs::remove_file(unverified_part_path);
        return Err(UpdaterError::VerificationFailed);
    }

    if let Err(err) = fs::rename(unverified_part_path, verified_output_path) {
        let _ = fs::remove_file(unverified_part_path);
        return Err(UpdaterError::Install(err.to_string()));
    }
    Ok(downloaded)
}

pub(crate) fn backup_path_for(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("clipboardx-app");
    target.with_file_name(format!("{name}.old"))
}

pub(crate) fn copy_then_atomic_rename(
    staged_binary: &Path,
    target_binary: &Path,
    original_mode: Option<u32>,
) -> std::io::Result<()> {
    copy_then_atomic_rename_inner(staged_binary, target_binary, original_mode, true)
}

/// Copies `source` over `target_binary` via a sibling temp file + atomic rename while leaving
/// `source` in place. Used for non-destructive snapshots of the live executable when hard links
/// are unsupported.
pub(crate) fn copy_then_atomic_rename_preserving_source(
    source: &Path,
    target_binary: &Path,
    original_mode: Option<u32>,
) -> std::io::Result<()> {
    copy_then_atomic_rename_inner(source, target_binary, original_mode, false)
}

/// Copies `source` over `target_binary` via a sibling temp file + atomic rename. When
/// `remove_source` is `true` the source is treated as a disposable staged binary and unlinked
/// after a successful rename; snapshot callers that copy the live executable must pass `false`
/// so a hard-link-unsupported filesystem (exFAT/FAT32/network shares) never loses the live path.
fn copy_then_atomic_rename_inner(
    source: &Path,
    target_binary: &Path,
    original_mode: Option<u32>,
    remove_source: bool,
) -> std::io::Result<()> {
    let temp_target = unique_temp_target_path(target_binary);
    let _ = fs::remove_file(&temp_target);

    let copy_res = (|| -> std::io::Result<()> {
        let mut src = File::open(source)?;
        let mut dst = File::create(&temp_target)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&temp_target);
        return Err(err);
    }

    if let Err(err) = ensure_executable_permissions(&temp_target, original_mode) {
        let _ = fs::remove_file(&temp_target);
        return Err(std::io::Error::other(err.to_string()));
    }

    if let Err(err) = fs::rename(&temp_target, target_binary) {
        let _ = fs::remove_file(&temp_target);
        return Err(err);
    }

    if remove_source {
        let _ = fs::remove_file(source);
    }
    Ok(())
}

pub(crate) fn existing_unix_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .ok()
            .map(|meta| meta.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn compute_file_sha256(path: &Path) -> Result<String, UpdaterError> {
    let mut file = File::open(path).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|err| UpdaterError::Install(err.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn is_zip_archive(path: &Path) -> Result<bool, UpdaterError> {
    let mut file = File::open(path).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut magic = [0u8; 4];
    let n = file
        .read(&mut magic)
        .map_err(|err| UpdaterError::Install(err.to_string()))?;
    Ok(n == 4 && &magic == b"PK\x03\x04")
}

fn extract_binary_from_zip(
    zip_path: &Path,
    executable_name: &str,
    dest_path: &Path,
) -> Result<(), UpdaterError> {
    extract_binary_from_zip_with_limit(
        zip_path,
        executable_name,
        dest_path,
        MAX_EXTRACTED_BINARY_BYTES,
    )
}

fn extract_binary_from_zip_with_limit(
    zip_path: &Path,
    executable_name: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> Result<(), UpdaterError> {
    let file = File::open(zip_path).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| UpdaterError::Install(err.to_string()))?;

    let target_lower = executable_name.to_ascii_lowercase();
    let mut fallback_idx: Option<usize> = None;
    let mut selected_idx: Option<usize> = None;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|err| UpdaterError::Install(err.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let Some(safe_path) = entry.enclosed_name() else {
            continue;
        };
        let Some(name) = safe_path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };

        if name == executable_name {
            selected_idx = Some(idx);
            break;
        }
        if fallback_idx.is_none()
            && (name.eq_ignore_ascii_case(&target_lower)
                || name.eq_ignore_ascii_case("ClipboardX.exe")
                || name.eq_ignore_ascii_case("clipboardx"))
        {
            fallback_idx = Some(idx);
        }
    }

    if let Some(idx) = selected_idx.or(fallback_idx) {
        let entry = archive
            .by_index(idx)
            .map_err(|err| UpdaterError::Install(err.to_string()))?;
        let mut limited = entry.take(max_bytes.saturating_add(1));
        let mut out =
            File::create(dest_path).map_err(|err| UpdaterError::Install(err.to_string()))?;
        let copy_res =
            std::io::copy(&mut limited, &mut out).and_then(|copied| out.flush().map(|()| copied));
        drop(out);
        return match copy_res {
            Ok(copied) if copied > max_bytes => {
                let _ = fs::remove_file(dest_path);
                Err(UpdaterError::Install(format!(
                    "extracted executable exceeds maximum allowed limit ({max_bytes} bytes)"
                )))
            }
            Ok(_) => Ok(()),
            Err(err) => {
                let _ = fs::remove_file(dest_path);
                Err(UpdaterError::Install(err.to_string()))
            }
        };
    }

    Err(UpdaterError::Install(format!(
        "executable '{executable_name}' not found inside release archive"
    )))
}

pub(crate) fn ensure_executable_permissions(
    path: &Path,
    preserved_mode: Option<u32>,
) -> Result<(), UpdaterError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = preserved_mode
            .map(|m| (m & 0o0777) | 0o700)
            .unwrap_or(0o755);
        let perms = fs::Permissions::from_mode(mode);
        fs::set_permissions(path, perms).map_err(|err| UpdaterError::Install(err.to_string()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, preserved_mode);
    }
    Ok(())
}

pub(crate) fn sanitize_tag(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};
    use zip::write::SimpleFileOptions;

    use super::*;

    fn make_installer_test_dir(tag: &str) -> PathBuf {
        let (pid, seq) = next_temp_id();
        let dir = std::env::temp_dir().join(format!(
            "cbx-updater-{tag}-{pid}-{seq}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn verifies_zip_release_rejects_bad_hash_and_replaces_atomically() {
        let root = make_installer_test_dir("zip-atomic");

        let zip_path = root.join("release.zip");
        {
            let file = File::create(&zip_path).ok();
            assert!(file.is_some());
            if let Some(f) = file {
                let mut zw = zip::ZipWriter::new(f);
                let _ = zw.start_file("clipboardx-app.exe", SimpleFileOptions::default());
                let _ = zw.write_all(b"NEW-BINARY-PAYLOAD-V2");
                let _ = zw.finish();
            }
        }

        let sha = compute_file_sha256(&zip_path).unwrap_or_default();
        let signing_key = SigningKey::from_bytes(&[23u8; 32]);
        let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let msg = canonical_asset_signing_bytes("0.2.0", "windows-x86_64", &sha);
        let sig_hex = hex::encode(signing_key.sign(&msg).to_bytes());

        let info = UpdateReleaseInfo {
            version: "0.2.0".to_owned(),
            published_at: "2026-12-03T00:00:00Z".to_owned(),
            release_url: "https://github.com/GXSZone/ClipboardX/releases/tag/v0.2.0".to_owned(),
            notes: "Test release".to_owned(),
            download_url: "https://example.com/release.zip".to_owned(),
            sha256_hex: sha,
            signature_hex: sig_hex,
        };

        let staging = root.join("staging");
        let staged = verify_staged_file(
            &zip_path,
            &info,
            &staging,
            &pub_hex,
            "windows-x86_64",
            Path::new("clipboardx-app.exe"),
        );
        assert!(staged.is_ok());

        if let Ok(staged_update) = staged {
            assert_eq!(staged_update.version(), "0.2.0");
            assert_eq!(
                staged_update.release_url(),
                "https://github.com/GXSZone/ClipboardX/releases/tag/v0.2.0"
            );
            let staged_bin = staged_update.staged_path().to_path_buf();
            let target_bin = root.join("clipboardx-app.exe");
            let _ = fs::write(&target_bin, b"OLD-BINARY-V1");

            let backup = apply_atomic_binary_replacement(&staged_bin, &target_bin);
            assert!(backup.is_ok());
            assert_eq!(
                fs::read(&target_bin).ok().as_deref(),
                Some(b"NEW-BINARY-PAYLOAD-V2".as_slice())
            );
            assert_eq!(
                backup
                    .as_ref()
                    .ok()
                    .and_then(|p| fs::read(p).ok())
                    .as_deref(),
                Some(b"OLD-BINARY-V1".as_slice())
            );

            cleanup_stale_backup(&target_bin);
            assert!(backup.as_ref().ok().is_some_and(|p| !p.exists()));
        }

        let bad_path = root.join("tampered.zip");
        let _ = fs::write(&bad_path, b"corrupted");
        let bad_res = verify_staged_file(
            &bad_path,
            &info,
            &staging,
            &pub_hex,
            "windows-x86_64",
            Path::new("clipboardx-app.exe"),
        );
        assert!(matches!(bad_res, Err(UpdaterError::VerificationFailed)));
        assert!(!bad_path.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn opaque_staged_update_handles_raw_appimage_payload_and_locale() {
        let root = make_installer_test_dir("appimage");

        let appimage = root.join("ClipboardX-0.7.0.AppImage");
        let _ = fs::write(&appimage, b"ELF-APPIMAGE-PAYLOAD-V7");
        let sha = compute_file_sha256(&appimage).unwrap_or_default();
        let signing_key = SigningKey::from_bytes(&[41u8; 32]);
        let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let msg = canonical_asset_signing_bytes("0.7.0", "linux-x86_64", &sha);
        let sig_hex = hex::encode(signing_key.sign(&msg).to_bytes());

        let info = UpdateReleaseInfo {
            version: "0.7.0".to_owned(),
            published_at: "2026-12-04T00:00:00Z".to_owned(),
            release_url: "https://github.com/GXSZone/ClipboardX/releases/tag/v0.7.0".to_owned(),
            notes: "AppImage release".to_owned(),
            download_url: "https://example.com/ClipboardX.AppImage".to_owned(),
            sha256_hex: sha,
            signature_hex: sig_hex,
        };

        let staged = verify_staged_file(
            &appimage,
            &info,
            &root.join("staging"),
            &pub_hex,
            "linux-x86_64",
            Path::new("clipboardx-app"),
        );
        assert!(staged.is_ok());
        if let Ok(staged) = staged {
            let localized = staged.with_locale("zh-CN");
            assert_eq!(localized.version(), "0.7.0");
            assert_eq!(localized.locale(), Some("zh-CN"));
            assert_eq!(
                fs::read(localized.staged_path()).ok().as_deref(),
                Some(b"ELF-APPIMAGE-PAYLOAD-V7".as_slice())
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn streaming_download_verifies_sha256_before_committing_and_enforces_size_bounds() {
        let root = make_installer_test_dir("download-limit");
        let part_path = unique_part_path(&root, "0.8.0");
        let verified_path = unique_verified_archive_path(&root, "0.8.0");
        let exact_bytes = [b'D'; 64];
        let exact_sha = hex::encode(Sha256::digest(exact_bytes));

        // 1. Declared Content-Length exceeding limit is rejected before writing any file.
        let mut cursor = std::io::Cursor::new([b'A'; 16]);
        let res = stream_download_and_verify_sha256_with_limit(
            &mut cursor,
            &part_path,
            &verified_path,
            &exact_sha,
            Some(65),
            64,
            |_, _| {},
        );
        assert!(matches!(res, Err(UpdaterError::Network(_))));
        assert!(!part_path.exists());
        assert!(!verified_path.exists());

        // 2. Streaming payload exceeding limit without Content-Length aborts and cleans up.
        let mut overflowing = std::io::Cursor::new([b'B'; 128]);
        let res = stream_download_and_verify_sha256_with_limit(
            &mut overflowing,
            &part_path,
            &verified_path,
            &exact_sha,
            None,
            64,
            |_, _| {},
        );
        assert!(matches!(res, Err(UpdaterError::Network(_))));
        assert!(!part_path.exists());
        assert!(!verified_path.exists());

        // 3. SHA-256 mismatch aborts before committing to verified_output_path and leaves zero files.
        let mut wrong_hash_stream = std::io::Cursor::new([b'E'; 64]);
        let res = stream_download_and_verify_sha256_with_limit(
            &mut wrong_hash_stream,
            &part_path,
            &verified_path,
            &exact_sha,
            Some(64),
            64,
            |_, _| {},
        );
        assert!(matches!(res, Err(UpdaterError::VerificationFailed)));
        assert!(!part_path.exists());
        assert!(!verified_path.exists());

        // 4. Matching SHA-256 within limit commits atomically to verified_output_path.
        let mut exact = std::io::Cursor::new(exact_bytes);
        let mut reported = 0u64;
        let res = stream_download_and_verify_sha256_with_limit(
            &mut exact,
            &part_path,
            &verified_path,
            &exact_sha,
            Some(64),
            64,
            |done, _| {
                reported = done;
            },
        );
        assert_eq!(res.ok(), Some(64));
        assert_eq!(reported, 64);
        assert!(!part_path.exists());
        assert_eq!(fs::read(&verified_path).ok().map(|v| v.len()), Some(64));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn zip_extraction_rejects_oversized_entry_and_removes_partial_output() {
        let root = make_installer_test_dir("zip-limit");
        let zip_path = root.join("oversized.zip");
        {
            let file = File::create(&zip_path).ok();
            assert!(file.is_some());
            if let Some(f) = file {
                let mut zw = zip::ZipWriter::new(f);
                let _ = zw.start_file("clipboardx-app.exe", SimpleFileOptions::default());
                let _ = zw.write_all(&[b'Z'; 65]);
                let _ = zw.finish();
            }
        }

        let dest = root.join("extracted-clipboardx-app.exe");
        let rejected =
            extract_binary_from_zip_with_limit(&zip_path, "clipboardx-app.exe", &dest, 64);
        assert!(matches!(rejected, Err(UpdaterError::Install(_))));
        assert!(!dest.exists());

        let allowed =
            extract_binary_from_zip_with_limit(&zip_path, "clipboardx-app.exe", &dest, 65);
        assert!(allowed.is_ok());
        assert_eq!(fs::read(&dest).ok().map(|v| v.len()), Some(65));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unique_temp_paths_include_pid_and_monotonic_sequence() {
        let root = Path::new("staging");
        let pid_marker = format!("-{}-", std::process::id());

        let part_a = unique_part_path(root, "0.8.0");
        let part_b = unique_part_path(root, "0.8.0");
        assert_ne!(part_a, part_b);
        assert!(part_a.to_string_lossy().contains(&pid_marker));
        assert!(part_b.to_string_lossy().contains(&pid_marker));

        let staged_a = unique_staged_binary_path(root, "0.8.0", "ClipboardX.msi");
        let staged_b = unique_staged_binary_path(root, "0.8.0", "ClipboardX.msi");
        assert_ne!(staged_a, staged_b);
        assert_eq!(staged_a.extension().and_then(|e| e.to_str()), Some("msi"));
        assert!(staged_a.to_string_lossy().contains(&pid_marker));

        let target = root.join("clipboardx-app.exe");
        let tmp_a = unique_temp_target_path(&target);
        let tmp_b = unique_temp_target_path(&target);
        assert_ne!(tmp_a, tmp_b);
        assert!(tmp_a.to_string_lossy().contains(&pid_marker));
        assert!(tmp_b.to_string_lossy().contains(&pid_marker));
    }

    #[test]
    fn prune_stale_updates_dir_evicts_expired_staging_and_preserves_fresh_or_unrelated_entries() {
        let root = make_installer_test_dir("prune-staging");
        let part = unique_part_path(&root, "0.8.4");
        let verified = unique_verified_archive_path(&root, "0.8.4");
        let staged_file = unique_staged_binary_path(&root, "0.8.4", "clipboardx.exe");
        let staged_dir = root.join("staged-0.8.4-dir");
        let probe = root.join(".clipboardx-update-probe-1-0");
        let unrelated = root.join("keep-me.txt");

        assert!(fs::write(&part, b"partial").is_ok());
        assert!(fs::write(&verified, b"archive").is_ok());
        assert!(fs::write(&staged_file, b"binary").is_ok());
        assert!(fs::create_dir_all(&staged_dir).is_ok());
        assert!(fs::write(staged_dir.join("inner.bin"), b"inner").is_ok());
        assert!(fs::write(&probe, b"").is_ok());
        assert!(fs::write(&unrelated, b"user-note").is_ok());

        // Active download protection window: fresh entries must NOT be deleted.
        let now = SystemTime::now();
        assert_eq!(
            prune_stale_updates_dir_at(&root, Duration::from_secs(3600), now),
            0
        );
        assert!(part.exists());
        assert!(verified.exists());
        assert!(staged_file.exists());
        assert!(staged_dir.exists());
        assert!(probe.exists());
        assert!(unrelated.exists());

        // Once older than min_age, all 5 managed staging entries are pruned while unrelated files survive.
        let future = now + Duration::from_secs(3700);
        assert_eq!(
            prune_stale_updates_dir_at(&root, Duration::from_secs(3600), future),
            5
        );
        assert!(!part.exists());
        assert!(!verified.exists());
        assert!(!staged_file.exists());
        assert!(!staged_dir.exists());
        assert!(!probe.exists());
        assert!(unrelated.is_file());

        // Cold-startup zero-age sweep clears freshly written staging leftovers immediately.
        assert!(fs::write(&part, b"interrupted").is_ok());
        assert_eq!(prune_stale_updates_dir(&root, Duration::ZERO), 1);
        assert!(!part.exists());
        assert!(unrelated.is_file());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_active_staged_update_survives_hourly_prune_beyond_one_hour() {
        let root = make_installer_test_dir("protected-staged");
        let active_staged = unique_staged_binary_path(&root, "0.8.22", "clipboardx.exe");
        let abandoned_staged = unique_staged_binary_path(&root, "0.8.20", "clipboardx.exe");
        assert!(fs::write(&active_staged, b"ready-to-restart-payload").is_ok());
        assert!(fs::write(&abandoned_staged, b"stale-abandoned-payload").is_ok());

        let staged_handle = StagedUpdate::from_executable_for_test(
            "0.8.22",
            "https://github.com/GXSZone/ClipboardX/releases/tag/v0.8.22",
            active_staged.clone(),
        );
        mark_staged_update_protected(&root, &staged_handle);

        // Even 2 hours later, periodic hourly prune must preserve the active staged installer
        // while still reaping unrelated abandoned staging entries.
        let future = SystemTime::now() + Duration::from_secs(7200);
        assert_eq!(
            prune_stale_updates_dir_at(&root, Duration::from_secs(3600), future),
            1
        );
        assert!(
            active_staged.is_file(),
            "active staged installer awaiting restart must survive hourly prune"
        );
        assert!(!abandoned_staged.exists());

        // Cold startup (Duration::ZERO) clears both the protection marker and leftover files.
        assert_eq!(prune_stale_updates_dir(&root, Duration::ZERO), 1);
        assert!(!active_staged.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_ensure_executable_permissions_strips_setuid_setgid_and_sticky_bits() {
        let root = make_installer_test_dir("perm_mask");
        let bin = root.join("clipboardx-bin");
        assert!(fs::write(&bin, b"binary").is_ok());
        assert!(ensure_executable_permissions(&bin, Some(0o6755)).is_ok());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let applied = fs::metadata(&bin)
                .map(|m| m.permissions().mode() & 0o7777)
                .ok();
            assert_eq!(applied, Some(0o0755));
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_binary_replacement_prepares_permissions_first_and_reports_rollback_status() {
        let root = make_installer_test_dir("rollback_faults");
        let target = root.join("clipboardx");
        let staged = root.join("clipboardx.new");
        let backup = root.join("clipboardx.old");
        assert!(fs::write(&target, b"v1-live").is_ok());
        assert!(fs::write(&staged, b"v2-staged").is_ok());

        // Case 1: Permission setup fails BEFORE moving live binary -> live target untouched.
        let perm_err = apply_atomic_binary_replacement_with_ops(
            &staged,
            &target,
            &backup,
            Some(0o755),
            || target.exists(),
            |_, _| Err(UpdaterError::Install("simulated chmod EPERM".to_owned())),
            |from, to| fs::rename(from, to),
            |from, to, _| fs::rename(from, to),
            |from, to| fs::rename(from, to),
        );
        assert!(perm_err.is_err());
        assert_eq!(fs::read(&target).ok().as_deref(), Some(&b"v1-live"[..]));
        assert!(!backup.exists());

        // Case 2: Install fails and rollback succeeds -> error states restored, live intact.
        let restored_err = apply_atomic_binary_replacement_with_ops(
            &staged,
            &target,
            &backup,
            Some(0o755),
            || target.exists(),
            |_, _| Ok(()),
            |from, to| fs::rename(from, to),
            |_, _, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated install failure",
                ))
            },
            |from, to| fs::rename(from, to),
        );
        let restored_msg = restored_err
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(restored_msg.contains("restored previous executable"));
        assert_eq!(fs::read(&target).ok().as_deref(), Some(&b"v1-live"[..]));
        assert!(!backup.exists());

        // Case 3: Both install and rollback fail -> error reports rollback failure & backup path.
        let double_err = apply_atomic_binary_replacement_with_ops(
            &staged,
            &target,
            &backup,
            Some(0o755),
            || target.exists(),
            |_, _| Ok(()),
            |from, to| fs::rename(from, to),
            |_, _, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated install failure",
                ))
            },
            |_, _| {
                Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated rollback failure",
                ))
            },
        );
        let double_msg = double_err.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(
            double_msg.contains("rollback from") && double_msg.contains("also failed"),
            "double failure must report rollback failure and backup location: {double_msg}"
        );
        assert!(!target.exists());
        assert_eq!(fs::read(&backup).ok().as_deref(), Some(&b"v1-live"[..]));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn property_binary_replacement_preserves_live_or_backup_across_all_fault_combinations() {
        for had_target in [false, true] {
            for fail_perm in [false, true] {
                for fail_install in [false, true] {
                    for fail_rollback in [false, true] {
                        let root = make_installer_test_dir(&format!(
                            "prop_{had_target}_{fail_perm}_{fail_install}_{fail_rollback}"
                        ));
                        let target = root.join("clipboardx");
                        let staged = root.join("clipboardx.new");
                        let backup = root.join("clipboardx.old");
                        if had_target {
                            assert!(fs::write(&target, b"v1-old").is_ok());
                        }
                        assert!(fs::write(&staged, b"v2-new").is_ok());

                        let res = apply_atomic_binary_replacement_with_ops(
                            &staged,
                            &target,
                            &backup,
                            Some(0o755),
                            || target.exists(),
                            |_, _| {
                                if fail_perm {
                                    Err(UpdaterError::Install("chmod err".to_owned()))
                                } else {
                                    Ok(())
                                }
                            },
                            |from, to| fs::rename(from, to),
                            |from, to, _| {
                                if fail_install {
                                    Err(std::io::Error::other("install err"))
                                } else {
                                    fs::rename(from, to)
                                }
                            },
                            |from, to| {
                                if fail_rollback {
                                    Err(std::io::Error::other("rollback err"))
                                } else {
                                    fs::rename(from, to)
                                }
                            },
                        );

                        if !fail_perm && !fail_install {
                            assert!(res.is_ok());
                            assert_eq!(fs::read(&target).ok().as_deref(), Some(&b"v2-new"[..]));
                        } else {
                            assert!(res.is_err());
                            if had_target {
                                // Either target still holds v1-old, or backup holds v1-old and error explicitly says so.
                                let live_ok =
                                    fs::read(&target).ok().as_deref() == Some(&b"v1-old"[..]);
                                let backup_ok =
                                    fs::read(&backup).ok().as_deref() == Some(&b"v1-old"[..]);
                                assert!(live_ok || backup_ok);
                                if !live_ok {
                                    let msg = res.err().map(|e| e.to_string()).unwrap_or_default();
                                    assert!(msg.contains("also failed"));
                                }
                            }
                        }
                        let _ = fs::remove_dir_all(&root);
                    }
                }
            }
        }
    }
    #[test]
    fn counterexample_snapshot_copy_fallback_preserves_live_executable() {
        let dir = make_installer_test_dir("snapshot-preserve");
        let live = dir.join("clipboardx");
        let backup = dir.join("clipboardx.old");
        assert!(fs::write(&live, b"live-binary-bytes").is_ok());

        // Directly exercise the copy fallback used when hard_link is unsupported.
        let res = copy_then_atomic_rename_preserving_source(&live, &backup, None);
        assert!(res.is_ok(), "snapshot copy fallback failed: {res:?}");
        assert!(
            live.exists(),
            "live executable must survive snapshot copy fallback"
        );
        assert_eq!(fs::read(&live).unwrap_or_default(), b"live-binary-bytes");
        assert_eq!(fs::read(&backup).unwrap_or_default(), b"live-binary-bytes");

        // Stage-install semantics still consume the staged source after a successful rename.
        let staged = dir.join("clipboardx.staged");
        let target = dir.join("clipboardx.new");
        assert!(fs::write(&staged, b"staged-binary").is_ok());
        assert!(copy_then_atomic_rename(&staged, &target, None).is_ok());
        assert_eq!(fs::read(&target).unwrap_or_default(), b"staged-binary");
        assert!(
            !staged.exists(),
            "staged source is removed after successful install copy"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
