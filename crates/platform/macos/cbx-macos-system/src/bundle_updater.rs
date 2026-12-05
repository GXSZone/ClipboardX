//! macOS `.app` bundle transactional atomic self-update (`renamex_np(RENAME_SWAP)`),
//! RAII `flock` installer lock with explicit `unlock()`, App Translocation guard,
//! `ditto`/`plutil`/`codesign` verification, automatic rollback, and dangling symlink cleanup.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use cbx_model::{SelfUpdateStrategy, UpdaterError};
use sha2::{Digest, Sha256};

/// Maximum duration waited when launching the replacement `.app` bundle.
pub const STARTUP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);

const STAGE_PREFIX: &str = ".clipboardx-update-";

/// Lifecycle phase persisted beside a staged macOS `.app` bundle during an update transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupState {
    Reserved,
    Waiting,
    OpeningData,
    Ready,
    FailedBeforeData,
}

impl StartupState {
    pub const fn as_bytes(self) -> &'static [u8] {
        match self {
            Self::Reserved => b"reserved",
            Self::Waiting => b"waiting",
            Self::OpeningData => b"opening-data",
            Self::Ready => b"ready",
            Self::FailedBeforeData => b"failed-before-data",
        }
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, UpdaterError> {
        match raw {
            b"reserved" => Ok(Self::Reserved),
            b"waiting" => Ok(Self::Waiting),
            b"opening-data" => Ok(Self::OpeningData),
            b"ready" => Ok(Self::Ready),
            b"failed-before-data" => Ok(Self::FailedBeforeData),
            _ => Err(UpdaterError::Install(
                "invalid ClipboardX update startup state".to_owned(),
            )),
        }
    }
}

/// Exclusive `flock` guard held during a macOS `.app` update transaction.
///
/// Explicitly invokes `File::unlock()` in `Drop` before closing the descriptor so the lock
/// releases immediately even if another thread in the same process is mid-`posix_spawn`.
#[derive(Debug)]
pub struct InstallerLock(fs::File);

impl InstallerLock {
    pub fn try_acquire(lock_path: &Path) -> io::Result<Option<Self>> {
        let file = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(err)) => Err(err),
        }
    }
}

impl Drop for InstallerLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Detects whether an executable or `.app` bundle path runs inside a read-only macOS Gatekeeper
/// App Translocation randomized mount (`/AppTranslocation/`).
pub fn is_app_translocated(path: &Path) -> bool {
    if path_has_app_translocation_segment(path) {
        return true;
    }
    fs::canonicalize(path).is_ok_and(|canonical| path_has_app_translocation_segment(&canonical))
}

fn path_has_app_translocation_segment(path: &Path) -> bool {
    path.components().any(|comp| {
        comp.as_os_str()
            .to_str()
            .is_some_and(|seg| seg.eq_ignore_ascii_case("AppTranslocation"))
    }) || path.to_string_lossy().contains("/AppTranslocation/")
}

/// Extracts the enclosing `.app` bundle root from a `<App>.app/Contents/MacOS/<bin>` path.
pub fn enclosing_app_bundle(executable: &Path) -> Option<PathBuf> {
    let macos_dir = executable.parent()?;
    if !macos_dir.ends_with("Contents/MacOS") {
        return None;
    }
    let bundle = macos_dir.parent()?.parent()?;
    bundle
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        .then(|| bundle.to_path_buf())
}

/// Computes the deterministic per-installation staging prefix for `installed`.
pub fn stage_prefix(installed: &Path) -> String {
    let digest = Sha256::digest(installed.as_os_str().as_encoded_bytes());
    format!("{STAGE_PREFIX}{}-", hex::encode(&digest[..12]))
}

/// Returns whether a symlink target name is a valid sibling stage entry for `installed`.
pub fn is_valid_active_target_name(installed: &Path, target: &Path) -> bool {
    target.components().count() == 1
        && target
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&stage_prefix(installed)))
}

/// Returns whether the updater may safely roll back to the previous `.app` bundle after failure.
pub const fn can_restore_after_launch_failure(
    phase: Option<StartupState>,
    rejected: bool,
    still_active: bool,
) -> bool {
    if !still_active {
        return false;
    }
    match phase {
        Some(StartupState::FailedBeforeData) => true,
        Some(StartupState::Waiting) => rejected,
        _ => false,
    }
}

fn can_write_dir(dir: &Path) -> bool {
    let probe = dir.join(format!(".cbx-macos-write-probe-{}", std::process::id()));
    let created = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .is_ok();
    if created {
        let _ = fs::remove_file(&probe);
    }
    created
}

/// Detects whether `current_exe` supports in-app macOS `.app` bundle transactional updates.
pub fn detect_update_strategy(current_exe: &Path) -> SelfUpdateStrategy {
    if is_app_translocated(current_exe) {
        return SelfUpdateStrategy::ExternalManual;
    }
    let resolved = fs::canonicalize(current_exe).unwrap_or_else(|_| current_exe.to_path_buf());
    let Some(bundle) = enclosing_app_bundle(&resolved) else {
        return SelfUpdateStrategy::ExternalManual;
    };
    if is_app_translocated(&bundle) {
        return SelfUpdateStrategy::ExternalManual;
    }
    match bundle.parent() {
        Some(parent) if can_write_dir(parent) => SelfUpdateStrategy::MacOsAppBundleTransaction,
        _ => SelfUpdateStrategy::ExternalManual,
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::{CString, c_char};
    use std::fs;
    use std::io;
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use cbx_model::{SelfUpdateStrategy, UpdateApplyResult, UpdaterError};

    use super::{
        InstallerLock, STARTUP_CONFIRM_TIMEOUT, StartupState, detect_update_strategy,
        enclosing_app_bundle, is_app_translocated, is_valid_active_target_name, stage_prefix,
    };

    const APP_NAME: &str = "ClipboardX.app";
    const BUNDLE_ID: &str = "dev.clipboardx.app";
    const STARTUP_STATE: &str = "startup-state";
    const INSTALLER_LOCK: &str = "installer.lock";

    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
    }

    fn install_error(error: impl std::fmt::Display) -> UpdaterError {
        UpdaterError::Install(error.to_string())
    }

    fn is_real_directory(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
    }

    fn active_link(installed: &Path) -> Result<PathBuf, UpdaterError> {
        let parent = installed
            .parent()
            .ok_or_else(|| install_error("missing application directory"))?;
        Ok(parent.join(format!("{}active", stage_prefix(installed))))
    }

    fn run_tool(command: &mut Command) -> Result<Vec<u8>, UpdaterError> {
        let output = command.output().map_err(install_error)?;
        if !output.status.success() {
            return Err(install_error(format!(
                "{} failed: {}",
                command.get_program().to_string_lossy(),
                String::from_utf8_lossy(&output.stderr).trim(),
            )));
        }
        Ok(output.stdout)
    }

    fn plist_value(info: &Path, key: &str) -> Result<String, UpdaterError> {
        let value = run_tool(
            Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(info),
        )?;
        Ok(String::from_utf8_lossy(&value).trim().to_owned())
    }

    fn verify_bundle(bundle: &Path) -> Result<(), UpdaterError> {
        if !is_real_directory(bundle) {
            return Err(install_error(
                "update artifact does not contain a ClipboardX .app bundle",
            ));
        }
        let info = bundle.join("Contents/Info.plist");
        let id = plist_value(&info, "CFBundleIdentifier")?;
        if id != BUNDLE_ID {
            return Err(install_error(
                "macOS update bundle CFBundleIdentifier does not match dev.clipboardx.app",
            ));
        }
        run_tool(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(bundle),
        )?;
        Ok(())
    }

    fn cleanup_dangling_active_link(installed: &Path) {
        let Ok(link) = active_link(installed) else {
            return;
        };
        let Ok(target) = fs::read_link(&link) else {
            return;
        };
        let dangling = !is_valid_active_target_name(installed, &target)
            || !is_real_directory(&link.with_file_name(&target));
        if dangling
            && let Err(err) = fs::remove_file(&link)
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(error = %err, "failed to remove dangling active update symlink");
        }
    }

    fn discard_abandoned_stages(installed: &Path) {
        let Some(parent) = installed.parent() else {
            return;
        };
        let prefix = stage_prefix(installed);
        let Ok(entries) = fs::read_dir(parent) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if !name.starts_with(&prefix) {
                continue;
            }
            let stage_dir = entry.path();
            let lock_path = stage_dir.join(INSTALLER_LOCK);
            let Ok(Some(guard)) = InstallerLock::try_acquire(&lock_path) else {
                continue;
            };
            let _ = fs::remove_dir_all(&stage_dir);
            drop(guard);
        }
        cleanup_dangling_active_link(installed);
    }

    fn set_startup_state(stage_dir: &Path, state: StartupState) -> Result<(), UpdaterError> {
        let state_file = stage_dir.join(STARTUP_STATE);
        let tmp = stage_dir.join("startup-state.tmp");
        fs::write(&tmp, state.as_bytes()).map_err(install_error)?;
        fs::rename(tmp, state_file).map_err(install_error)
    }

    /// Atomically exchanges two directories on the same APFS/HFS+ volume using `renamex_np`.
    pub fn atomic_swap_directories(a: &Path, b: &Path) -> io::Result<()> {
        const RENAME_SWAP: u32 = 0x0000_0002;
        let from = CString::new(a.as_os_str().as_encoded_bytes())?;
        let to = CString::new(b.as_os_str().as_encoded_bytes())?;
        // SAFETY: `from` and `to` are NUL-terminated C strings valid across `renamex_np`.
        if unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_SWAP) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    fn launch_replacement_with_timeout(installed: &Path) -> Result<(), UpdaterError> {
        let mut child = Command::new("/usr/bin/open")
            .arg("-n")
            .arg(installed)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(install_error)?;
        let deadline = Instant::now() + STARTUP_CONFIRM_TIMEOUT;
        loop {
            match child.try_wait().map_err(install_error)? {
                Some(status) if status.success() => return Ok(()),
                Some(status) => {
                    return Err(install_error(format!(
                        "LaunchServices open exited with status {status}"
                    )));
                }
                None => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(install_error(format!(
                            "launching updated ClipboardX.app timed out after {}s",
                            STARTUP_CONFIRM_TIMEOUT.as_secs()
                        )));
                    }
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    }

    pub fn apply_verified_update(
        staged_artifact: &Path,
        current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        if detect_update_strategy(current_exe) != SelfUpdateStrategy::MacOsAppBundleTransaction {
            return Ok(UpdateApplyResult::ManualOpenRequired {
                release_url: release_url.to_owned(),
            });
        }
        let canonical_exe = fs::canonicalize(current_exe).map_err(install_error)?;
        let installed = enclosing_app_bundle(&canonical_exe)
            .ok_or_else(|| install_error("macOS updates require an installed .app bundle"))?;
        if is_app_translocated(&installed) {
            return Ok(UpdateApplyResult::ManualOpenRequired {
                release_url: release_url.to_owned(),
            });
        }

        discard_abandoned_stages(&installed);

        let parent = installed
            .parent()
            .ok_or_else(|| install_error("missing parent directory for .app bundle"))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(install_error)?
            .as_nanos();
        let stage_dir = parent.join(format!(
            "{}{}-{stamp}",
            stage_prefix(&installed),
            std::process::id()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage_dir)
            .map_err(install_error)?;

        let lock = match InstallerLock::try_acquire(&stage_dir.join(INSTALLER_LOCK)) {
            Ok(Some(lock)) => lock,
            Ok(None) => {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(install_error("update installer lock is already held"));
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(install_error(err));
            }
        };

        let staged_app = stage_dir.join(APP_NAME);
        let extract_result = if is_real_directory(staged_artifact) {
            run_tool(
                Command::new("/usr/bin/ditto")
                    .arg(staged_artifact)
                    .arg(&staged_app),
            )
            .and_then(|_| verify_bundle(&staged_app))
        } else {
            run_tool(
                Command::new("/usr/bin/ditto")
                    .args(["-x", "-k"])
                    .arg(staged_artifact)
                    .arg(&stage_dir),
            )
            .and_then(|_| verify_bundle(&staged_app))
        };

        if let Err(err) = extract_result {
            drop(lock);
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(err);
        }

        set_startup_state(&stage_dir, StartupState::Reserved)?;
        let active = active_link(&installed)?;
        let tmp_link = stage_dir.join("activation-link");
        if let Some(stage_name) = stage_dir.file_name() {
            symlink(stage_name, &tmp_link).map_err(install_error)?;
            if let Err(err) = fs::rename(&tmp_link, &active) {
                let _ = fs::remove_file(&tmp_link);
                drop(lock);
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(install_error(err));
            }
        }

        if let Err(err) = atomic_swap_directories(&installed, &staged_app) {
            let _ = fs::remove_file(&active);
            drop(lock);
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(install_error(format!(
                "renamex_np bundle swap failed: {err}"
            )));
        }

        // Verify the newly promoted `.app` bundle; roll back atomically on any mismatch.
        if let Err(verify_err) = verify_bundle(&installed) {
            let _ = atomic_swap_directories(&installed, &staged_app);
            let _ = fs::remove_file(&active);
            drop(lock);
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(verify_err);
        }

        let _ = set_startup_state(&stage_dir, StartupState::Waiting);
        if let Err(launch_err) = launch_replacement_with_timeout(&installed) {
            let _ = atomic_swap_directories(&installed, &staged_app);
            let _ = fs::remove_file(&active);
            drop(lock);
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(launch_err);
        }

        let _ = set_startup_state(&stage_dir, StartupState::Ready);
        let _ = fs::remove_file(&active);
        // Explicitly release the `flock` before removing the backup stage directory.
        drop(lock);
        if let Err(err) = fs::remove_dir_all(&stage_dir) {
            tracing::warn!(error = %err, "could not remove previous macOS backup stage directory");
        }
        cleanup_dangling_active_link(&installed);

        Ok(UpdateApplyResult::RestartRequired {
            strategy: SelfUpdateStrategy::MacOsAppBundleTransaction,
        })
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use std::io;
    use std::path::Path;

    use cbx_model::{UpdateApplyResult, UpdaterError};

    pub fn atomic_swap_directories(_a: &Path, _b: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "macOS renamex_np requires macOS host",
        ))
    }

    pub fn apply_verified_update(
        _staged_artifact: &Path,
        _current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        Ok(UpdateApplyResult::ManualOpenRequired {
            release_url: release_url.to_owned(),
        })
    }
}

pub(crate) use imp::{apply_verified_update, atomic_swap_directories};

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    #[test]
    fn startup_state_and_rollback_rules_hold_invariants() {
        for state in [
            StartupState::Reserved,
            StartupState::Waiting,
            StartupState::OpeningData,
            StartupState::Ready,
            StartupState::FailedBeforeData,
        ] {
            assert_eq!(StartupState::from_bytes(state.as_bytes()).ok(), Some(state));
        }
        assert!(can_restore_after_launch_failure(
            Some(StartupState::FailedBeforeData),
            false,
            true
        ));
        assert!(can_restore_after_launch_failure(
            Some(StartupState::Waiting),
            true,
            true
        ));
        assert!(!can_restore_after_launch_failure(
            Some(StartupState::OpeningData),
            true,
            true
        ));
        assert!(!can_restore_after_launch_failure(
            Some(StartupState::FailedBeforeData),
            true,
            false
        ));
    }

    #[test]
    fn bundle_path_translocation_and_installer_lock_behave_deterministically() {
        let exe = Path::new("/Applications/ClipboardX.app/Contents/MacOS/ClipboardX");
        assert_eq!(
            enclosing_app_bundle(exe),
            Some(PathBuf::from("/Applications/ClipboardX.app"))
        );
        assert!(!is_app_translocated(exe));

        let translocated = Path::new(
            "/private/var/folders/x/y/T/AppTranslocation/1234/d/ClipboardX.app/Contents/MacOS/ClipboardX",
        );
        assert!(is_app_translocated(translocated));
        assert_eq!(
            detect_update_strategy(translocated),
            SelfUpdateStrategy::ExternalManual
        );

        let installed = Path::new("/Applications/ClipboardX.app");
        let valid_target = PathBuf::from(format!("{}123-456", stage_prefix(installed)));
        assert!(is_valid_active_target_name(installed, &valid_target));
        assert!(!is_valid_active_target_name(
            installed,
            Path::new("../escape")
        ));

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let lock_path = std::env::temp_dir().join(format!(
            "cbx-macos-installer-lock-{}-{nanos}.lock",
            std::process::id()
        ));
        let first = InstallerLock::try_acquire(&lock_path).ok().flatten();
        assert!(first.is_some());
        assert!(
            InstallerLock::try_acquire(&lock_path)
                .ok()
                .flatten()
                .is_none()
        );
        drop(first);
        let second = InstallerLock::try_acquire(&lock_path).ok().flatten();
        assert!(second.is_some());
        drop(second);
        let _ = fs::remove_file(&lock_path);
    }
}
