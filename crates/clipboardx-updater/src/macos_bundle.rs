//! Self-contained macOS `.app` bundle staging, verification, transactional swap,
//! startup confirmation, automatic rollback, and crash-recovery coordination.
//!
//! Pure state-machine rules, CLI parsing, App Translocation detection, and recovery
//! notice formatting compile unconditionally (or under `cfg(any(target_os = "macos", test))`)
//! so unit tests verify the core transaction invariants on every host OS. OS-specific bundle
//! staging, `ditto`/`codesign`/`plutil` execution, and `/usr/bin/open` relaunch live behind
//! `#[cfg(target_os = "macos")]` and call `clipboardx-platform`'s pure-safe primitives
//! directly with zero app-layer callback glue.

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", test))]
use std::thread;
use std::time::Duration;
#[cfg(any(target_os = "macos", test))]
use std::time::Instant;

use clipboardx_model::UpdaterError;
#[cfg(any(target_os = "macos", test))]
use sha2::{Digest, Sha256};

/// Internal helper CLI argument used to launch the detached macOS `.app` installer.
pub const INSTALL_ARG: &str = "--install-macos-update";

/// Internal CLI argument passed to the newly swapped `.app` bundle to validate startup handoff.
pub const START_ARG: &str = "--start-macos-update";

/// Maximum duration the helper waits for the previous UI process to release the single-instance lock.
pub const INSTANCE_LOCK_TIMEOUT: Duration = Duration::from_secs(20);

/// Maximum duration the helper waits for the newly swapped `.app` bundle to report `StartupState::Ready`.
pub const STARTUP_CONFIRM_TIMEOUT: Duration = Duration::from_secs(60);

#[cfg(any(target_os = "macos", test))]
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
    pub fn as_bytes(self) -> &'static [u8] {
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
            _ => Err(install_error("invalid ClipboardX update startup state")),
        }
    }
}

/// Parsed helper invocation arguments for `--install-macos-update`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MacOsInstallArgs {
    pub staged: Option<String>,
    pub version: Option<String>,
    pub locale: Option<String>,
    pub data_dir: Option<PathBuf>,
}

/// Parses `--install-macos-update <staged> <version> [locale] [data_dir]` from CLI arguments,
/// accepting slices both with and without leading `argv[0]`.
pub(crate) fn parse_install_cli_args(args: &[String]) -> Option<MacOsInstallArgs> {
    let start_idx = if args.first().map(String::as_str) == Some(INSTALL_ARG) {
        0
    } else if args.get(1).map(String::as_str) == Some(INSTALL_ARG) {
        1
    } else {
        return None;
    };

    let staged = args.get(start_idx + 1).cloned();
    let version = args.get(start_idx + 2).cloned();
    let locale = args.get(start_idx + 3).cloned().filter(|s| !s.is_empty());
    let data_dir = args
        .get(start_idx + 4)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);

    Some(MacOsInstallArgs {
        staged,
        version,
        locale,
        data_dir,
    })
}

/// Parses `--start-macos-update <staged_bundle_path>` from OS arguments,
/// accepting slices both with and without leading `argv[0]`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn parse_start_cli_arg(args: &[std::ffi::OsString]) -> Option<PathBuf> {
    let start_idx = if args.first().and_then(|s| s.to_str()) == Some(START_ARG) {
        0
    } else if args.get(1).and_then(|s| s.to_str()) == Some(START_ARG) {
        1
    } else {
        return None;
    };
    args.get(start_idx + 1).map(PathBuf::from)
}

/// Detects whether an executable or bundle path is running inside a read-only
/// macOS Gatekeeper App Translocation randomized mount (`/AppTranslocation/`).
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

/// Returns whether the installer helper may safely roll back to the previous `.app` bundle
/// after launching the replacement failed.
///
/// Rollback is permitted only when the stage is still active AND either:
/// - the new process explicitly failed before opening any database (`FailedBeforeData`), or
/// - launch itself was rejected while the phase remained `Waiting`.
///
/// Once the new version enters `OpeningData` or an unknown phase, the previous bundle must be
/// retained instead of blindly rolled back to prevent database schema downgrade corruption.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn can_restore_after_launch_failure(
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

/// Formats localized native recovery dialog copy without depending on `rust-i18n`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn format_recovery_dialog(
    locale: Option<&str>,
    error: &UpdaterError,
    previous: &Path,
) -> (String, String, String) {
    let is_zh = locale.is_some_and(|loc| {
        let lower = loc.trim().to_ascii_lowercase();
        lower.starts_with("zh")
    });
    if is_zh {
        (
            "ClipboardX 未能完成更新".to_owned(),
            format!(
                "{error}\n\nClipboardX 无法安全恢复旧版。旧版应用已保留在 {}。",
                previous.display()
            ),
            "在 Finder 中显示".to_owned(),
        )
    } else {
        (
            "ClipboardX could not finish updating".to_owned(),
            format!(
                "{error}\n\nClipboardX could not safely restore the previous application. It was kept at {}.",
                previous.display()
            ),
            "Show in Finder".to_owned(),
        )
    }
}

/// Computes the deterministic per-installation staging prefix for `installed`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn stage_prefix(installed: &Path) -> String {
    let digest = Sha256::digest(installed.as_os_str().as_encoded_bytes());
    format!("{STAGE_PREFIX}{}-", hex::encode(&digest[..12]))
}

/// Polls `acquire` every 50ms until the single-instance lock is obtained or `timeout` elapses.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn wait_for_instance_lock<T>(
    mut acquire: impl FnMut() -> Option<T>,
    timeout: Duration,
) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(lock) = acquire() {
            return Some(lock);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// Detects whether a symlink target name is a valid stage entry for `installed`.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn is_valid_active_target_name(installed: &Path, target: &Path) -> bool {
    target.components().count() == 1
        && target
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&stage_prefix(installed)))
}

fn install_error(error: impl std::fmt::Display) -> UpdaterError {
    UpdaterError::Install(error.to_string())
}

// ============================================================================
// macOS `.app` Bundle Staging & Transactional Installer (`target_os = "macos"`)
// ============================================================================

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::OsStr;
    use std::fs;
    use std::io::{self, Write};
    use std::os::unix::fs::{DirBuilderExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use clipboardx_model::UpdaterError;

    use super::{
        INSTALL_ARG, INSTANCE_LOCK_TIMEOUT, START_ARG, STARTUP_CONFIRM_TIMEOUT, StartupState,
        can_restore_after_launch_failure, format_recovery_dialog, install_error,
        is_app_translocated, is_valid_active_target_name, stage_prefix, wait_for_instance_lock,
    };

    const APP_NAME: &str = "ClipboardX.app";
    const BUNDLE_ID: &str = "dev.clipboardx.app";
    const STARTUP_STATE: &str = "startup-state";
    const STARTUP_ERROR: &str = "startup-error";
    const INSTALLER_LOCK: &str = "installer.lock";

    /// Owned handle to an extracted, code-sign-verified `.app` bundle inside a sibling stage directory.
    /// Dropping the last reference automatically removes the stage directory if it was never claimed.
    #[derive(Debug, PartialEq, Eq)]
    pub struct StagedBundle(PathBuf);

    impl StagedBundle {
        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for StagedBundle {
        fn drop(&mut self) {
            if let Some(directory) = self.0.parent()
                && let Err(err) = discard_unclaimed(directory)
            {
                tracing::warn!(error = %err, "could not discard staged ClipboardX application");
            }
        }
    }

    pub fn installed_bundle(current_exe: &Path) -> Result<PathBuf, UpdaterError> {
        let executable = fs::canonicalize(current_exe).map_err(install_error)?;
        let bundle = executable
            .parent()
            .filter(|directory| directory.ends_with("Contents/MacOS"))
            .and_then(Path::parent)
            .and_then(Path::parent)
            .filter(|directory| directory.extension().is_some_and(|ext| ext == "app"))
            .ok_or_else(|| install_error("macOS updates require an installed .app bundle"))?;
        Ok(bundle.to_owned())
    }

    pub(crate) fn stage_bundle(
        archive: &Path,
        current_exe: &Path,
        version: &str,
    ) -> Result<Arc<StagedBundle>, UpdaterError> {
        if is_app_translocated(current_exe) {
            return Err(install_error(
                "macOS App Translocation is active; move ClipboardX.app to Applications before updating",
            ));
        }
        let bundle = installed_bundle(current_exe)?;
        if is_app_translocated(&bundle) {
            return Err(install_error(
                "macOS App Translocation is active; move ClipboardX.app to Applications before updating",
            ));
        }
        let parent = bundle
            .parent()
            .ok_or_else(|| install_error("missing application directory"))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(install_error)?
            .as_nanos();
        let stage = parent.join(format!(
            "{}{}-{stamp}",
            stage_prefix(&bundle),
            std::process::id()
        ));
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&stage)
            .map_err(install_error)?;
        let app = stage.join(APP_NAME);
        // The caller verified the archive signature and hash. Use the same archive format as CI
        // so executable permissions and macOS metadata survive extraction.
        let result = run_tool(
            Command::new("/usr/bin/ditto")
                .args(["-x", "-k"])
                .arg(archive)
                .arg(&stage),
        )
        .and_then(|_| verify_bundle(&app, version));
        if let Err(err) = result {
            let _ = fs::remove_dir_all(&stage);
            return Err(err);
        }
        Ok(Arc::new(StagedBundle(app)))
    }

    pub fn validate_stage_path(installed: &Path, staged: &Path) -> Result<(), UpdaterError> {
        let prefix = stage_prefix(installed);
        let stage = staged.parent().filter(|dir| {
            dir.parent() == installed.parent()
                && dir
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix))
        });
        if staged.file_name().is_none_or(|name| name != APP_NAME)
            || stage.is_none_or(|dir| !is_real_directory(dir))
            || !is_real_directory(staged)
        {
            return Err(install_error("invalid macOS update staging path"));
        }
        Ok(())
    }

    /// Reclaims abandoned downloads, finished `Ready` updates no longer owned by a live installer,
    /// and any dangling `active` symlink left behind by a crashed helper.
    pub fn discard_abandoned_downloads(installed: &Path) -> Result<(), UpdaterError> {
        for stage in installation_stages(installed)? {
            let staged = stage.join(APP_NAME);
            let result = if matches!(startup_state(&staged), Ok(StartupState::Ready)) {
                discard_confirmed(&stage)
            } else {
                discard_unclaimed(&stage)
            };
            if let Err(err) = result {
                tracing::warn!(error = %err, "could not discard abandoned ClipboardX update");
            }
        }
        cleanup_dangling_active_link(installed);
        Ok(())
    }

    /// Removes the `active` symlink if its target directory no longer exists or is malformed.
    pub fn cleanup_dangling_active_link(installed: &Path) {
        let Ok(link) = active_link(installed) else {
            return;
        };
        let target = match fs::read_link(&link) {
            Ok(target) => target,
            Err(_) => return,
        };
        let is_dangling = if !is_valid_active_target_name(installed, &target) {
            true
        } else {
            let stage_dir = link.with_file_name(&target);
            !is_real_directory(&stage_dir)
        };
        if is_dangling
            && let Err(err) = fs::remove_file(&link)
            && err.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(
                error = %err,
                "could not remove dangling ClipboardX active update symlink"
            );
        }
    }

    /// Exclusive `flock` guard held by an active macOS update installer transaction.
    ///
    /// Explicitly invokes `File::unlock()` on `Drop` before closing the descriptor so the lock
    /// releases synchronously even if another thread in the same process is mid-`posix_spawn` and
    /// transiently holds a duplicate kernel `fileglob` reference before `O_CLOEXEC` runs.
    #[derive(Debug)]
    pub struct InstallerLock(fs::File);

    impl Drop for InstallerLock {
        fn drop(&mut self) {
            let _ = self.0.unlock();
        }
    }

    /// Publishes the stage the installed app must consult before opening its database. The installer
    /// holds the returned lock until it has consumed the startup result and finished cleanup.
    pub fn activate_stage(installed: &Path, staged: &Path) -> Result<InstallerLock, UpdaterError> {
        validate_stage_path(installed, staged)?;
        if startup_state(staged)? != StartupState::Reserved {
            return Err(install_error("ClipboardX update stage is not reserved"));
        }
        let directory = stage_directory(staged)?;
        let lock = open_installer_lock(directory).map_err(install_error)?;
        lock.try_lock().map_err(install_error)?;
        let guard = InstallerLock(lock);
        let name = directory
            .file_name()
            .ok_or_else(|| install_error("missing update stage name"))?;
        let temporary = directory.join("activation-link");
        let active = active_link(installed)?;
        symlink(name, &temporary).map_err(install_error)?;
        if let Err(err) = fs::rename(&temporary, active) {
            let _ = fs::remove_file(temporary);
            return Err(install_error(err));
        }
        Ok(guard)
    }

    /// Resolves the single active installation transaction without enumerating the parent directory.
    pub fn active_staged_bundle(installed: &Path) -> Result<Option<PathBuf>, UpdaterError> {
        let link = active_link(installed)?;
        let name = match fs::read_link(&link) {
            Ok(name) => name,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(install_error(err)),
        };
        if !is_valid_active_target_name(installed, &name) {
            return Err(install_error("invalid active ClipboardX update reference"));
        }
        let staged = link.with_file_name(name).join(APP_NAME);
        match fs::symlink_metadata(stage_directory(&staged)?) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(install_error(err)),
            Ok(_) => validate_stage_path(installed, &staged)?,
        }
        Ok(Some(staged))
    }

    /// Clears the transaction reference after restoring the previous application. The caller holds
    /// the single-instance lock so another installer cannot publish an update at the same time.
    pub fn deactivate_stage(installed: &Path) -> Result<(), UpdaterError> {
        match fs::remove_file(active_link(installed)?) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(install_error(err)),
        }
    }

    pub fn claim_stage(staged: &Path) -> Result<(), UpdaterError> {
        let state = state_path(staged)?;
        let mut file = fs::File::create_new(&state).map_err(install_error)?;
        if let Err(err) = file.write_all(StartupState::Reserved.as_bytes()) {
            let _ = fs::remove_file(state);
            return Err(install_error(err));
        }
        Ok(())
    }

    pub fn unclaim_stage(staged: &Path) -> Result<(), UpdaterError> {
        fs::remove_file(state_path(staged)?).map_err(install_error)
    }

    pub fn startup_state(staged: &Path) -> Result<StartupState, UpdaterError> {
        let raw = fs::read(state_path(staged)?).map_err(install_error)?;
        StartupState::from_bytes(&raw)
    }

    pub fn record_startup_error(staged: &Path, message: &str) -> Result<(), UpdaterError> {
        fs::write(stage_directory(staged)?.join(STARTUP_ERROR), message).map_err(install_error)
    }

    pub fn startup_error(staged: &Path) -> Option<String> {
        fs::read_to_string(staged.parent()?.join(STARTUP_ERROR)).ok()
    }

    pub fn set_startup_state(staged: &Path, status: StartupState) -> Result<(), UpdaterError> {
        let state = state_path(staged)?;
        let tmp = state.with_extension("tmp");
        fs::write(&tmp, status.as_bytes()).map_err(install_error)?;
        fs::rename(tmp, state).map_err(install_error)
    }

    /// Checks the signed bundle and the version advertised by the release manifest.
    pub fn verify_bundle(bundle: &Path, version: &str) -> Result<(), UpdaterError> {
        if !is_real_directory(bundle) {
            return Err(install_error(
                "update does not contain a ClipboardX app bundle",
            ));
        }
        let info = bundle.join("Contents/Info.plist");
        let id = plist_value(&info, "CFBundleIdentifier")?;
        let actual = plist_value(&info, "CFBundleShortVersionString")?;
        if id != BUNDLE_ID
            || actual.trim_start_matches(['v', 'V']) != version.trim_start_matches(['v', 'V'])
        {
            return Err(install_error(
                "macOS update bundle identifier or version does not match",
            ));
        }
        run_tool(
            Command::new("/usr/bin/codesign")
                .args(["--verify", "--deep", "--strict"])
                .arg(bundle),
        )?;
        Ok(())
    }

    /// Removes a claimed stage after successful startup or after restoring the previous application.
    pub fn remove_claimed_stage(installed: &Path, staged: &Path) -> Result<(), UpdaterError> {
        validate_stage_path(installed, staged)?;
        startup_state(staged)?;
        if plist_value(&staged.join("Contents/Info.plist"), "CFBundleIdentifier")? != BUNDLE_ID {
            return Err(install_error(
                "previous application bundle identifier does not match",
            ));
        }
        fs::remove_dir_all(stage_directory(staged)?).map_err(install_error)?;
        let _ = deactivate_stage(installed);
        Ok(())
    }

    /// Claims the staged bundle and spawns the detached installer helper process.
    pub fn handoff(
        executable: &Path,
        staged: &Path,
        version: &str,
        locale: &str,
        data_dir: Option<&Path>,
    ) -> Result<(), UpdaterError> {
        let installed = installed_bundle(executable)?;
        if is_app_translocated(&installed) {
            return Err(install_error(
                "macOS App Translocation is active; move ClipboardX.app to Applications before updating",
            ));
        }
        validate_stage_path(&installed, staged)?;
        claim_stage(staged)?;
        let mut cmd = Command::new(executable);
        cmd.arg(INSTALL_ARG)
            .arg(staged)
            .arg(version)
            .arg(locale)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(dir) = data_dir {
            cmd.arg(dir);
        }
        let helper = cmd.spawn();
        if let Err(err) = helper {
            release_claim(staged);
            return Err(install_error(err));
        }
        Ok(())
    }

    /// Executes the detached macOS `.app` bundle replacement transaction.
    pub fn run_installer(
        staged: Option<&OsStr>,
        version: Option<&OsStr>,
        locale: Option<&OsStr>,
        data_dir: Option<&Path>,
    ) -> Result<(), UpdaterError> {
        let (Some(staged), Some(version)) = (staged, version.and_then(OsStr::to_str)) else {
            return Err(install_error("missing staged application or version"));
        };
        let executable = std::env::current_exe().map_err(install_error)?;
        let installed = installed_bundle(&executable)?;
        let staged = Path::new(staged);
        validate_stage_path(&installed, staged)?;
        if startup_state(staged)? != StartupState::Reserved {
            return Err(install_error(
                "ClipboardX update stage has already been used",
            ));
        }
        let locale_str = locale.and_then(OsStr::to_str);
        if let Err(failure) = install_and_launch(
            &installed,
            staged,
            version,
            clipboardx_platform::try_acquire_single_instance,
            launch_bundle,
        ) {
            if let Some(previous) = failure.previous {
                tracing::error!(
                    error = %failure.error,
                    path = %previous.display(),
                    "previous ClipboardX application retained"
                );
                if let Some(dir) = data_dir {
                    crate::lifecycle::persist_recovery_notice(
                        dir,
                        &failure.error.to_string(),
                        &previous,
                    );
                }
                show_recovery(locale_str, &failure.error, &previous);
            }
            return Err(failure.error);
        }
        Ok(())
    }

    struct InstallFailure {
        error: UpdaterError,
        previous: Option<PathBuf>,
    }

    impl From<UpdaterError> for InstallFailure {
        fn from(error: UpdaterError) -> Self {
            Self {
                error,
                previous: None,
            }
        }
    }

    struct LaunchFailure {
        error: UpdaterError,
        rejected: bool,
    }

    impl LaunchFailure {
        fn rejected(error: UpdaterError) -> Self {
            Self {
                error,
                rejected: true,
            }
        }

        fn unconfirmed(error: UpdaterError) -> Self {
            Self {
                error,
                rejected: false,
            }
        }
    }

    fn install_and_launch<T>(
        installed: &Path,
        staged: &Path,
        version: &str,
        mut acquire_lock: impl FnMut() -> Option<T>,
        launch: impl Fn(&Path, Option<&Path>) -> Result<(), LaunchFailure>,
    ) -> Result<(), InstallFailure> {
        // The old UI holds this lock until it exits. Keep it through replacement to prevent
        // another launch from opening the old installation while the helper is working.
        let Some(guard) = wait_for_instance_lock(&mut acquire_lock, INSTANCE_LOCK_TIMEOUT) else {
            release_claim(staged);
            return Err(install_error("ClipboardX did not quit before the update timeout").into());
        };
        let replace = validate_stage_path(installed, staged)
            .and_then(|()| verify_bundle(staged, version))
            .and_then(|()| activate_stage(installed, staged))
            .and_then(|installer| {
                clipboardx_platform::atomic_swap_directories(installed, staged)
                    .map_err(install_error)?;
                Ok(installer)
            });
        let _installer = match replace {
            Ok(installer) => installer,
            Err(err) => {
                release_claim(staged);
                drop(guard);
                relaunch_after_failure(installed, &launch);
                return Err(err.into());
            }
        };
        let verification = verify_bundle(installed, version)
            .and_then(|()| set_startup_state(staged, StartupState::Waiting));
        if let Err(err) = verification {
            restore_bundle(installed, staged, &err)?;
            cleanup_claimed_stage(installed, staged);
            drop(guard);
            relaunch_after_failure(installed, &launch);
            return Err(err.into());
        }
        drop(guard);

        if let Err(failure) = launch(installed, Some(staged)) {
            let Some(guard) = acquire_lock() else {
                return Err(retained_bundle_error(failure.error, staged));
            };
            let phase = startup_state(staged).ok();
            let still_active = active_staged_bundle(installed)
                .is_ok_and(|active| active.as_deref() == Some(staged));
            if !can_restore_after_launch_failure(phase, failure.rejected, still_active) {
                return Err(retained_bundle_error(failure.error, staged));
            }
            restore_bundle(installed, staged, &failure.error)?;
            cleanup_claimed_stage(installed, staged);
            drop(guard);
            relaunch_after_failure(installed, &launch);
            return Err(failure.error.into());
        }
        cleanup_claimed_stage(installed, staged);
        Ok(())
    }

    fn release_claim(staged: &Path) {
        if let Err(err) = unclaim_stage(staged) {
            tracing::warn!(error = %err, "could not release staged ClipboardX update");
        }
    }

    fn restore_bundle(
        installed: &Path,
        previous: &Path,
        cause: &UpdaterError,
    ) -> Result<(), InstallFailure> {
        clipboardx_platform::atomic_swap_directories(installed, previous).map_err(|err| {
            retained_bundle_error(
                install_error(format!(
                    "{cause}; restoring the previous application failed: {err}"
                )),
                previous,
            )
        })?;
        if let Err(err) = deactivate_stage(installed) {
            tracing::warn!(error = %err, "could not clear the restored ClipboardX update reference");
        }
        Ok(())
    }

    fn launch_bundle(installed: &Path, previous: Option<&Path>) -> Result<(), LaunchFailure> {
        let mut command = Command::new("/usr/bin/open");
        command.arg("-n");
        if let Some(previous) = previous {
            let child = command
                .arg("-W")
                .arg(installed)
                .args(["--args", START_ARG])
                .arg(previous)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| LaunchFailure::rejected(install_error(err)))?;
            return wait_for_startup(child, previous);
        }
        let output = command
            .arg(installed)
            .output()
            .map_err(|err| LaunchFailure::rejected(install_error(err)))?;
        if !output.status.success() {
            return Err(LaunchFailure::rejected(install_error(format!(
                "LaunchServices could not open ClipboardX: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))));
        }
        Ok(())
    }

    fn wait_for_startup(mut child: Child, previous: &Path) -> Result<(), LaunchFailure> {
        let deadline = Instant::now() + STARTUP_CONFIRM_TIMEOUT;
        loop {
            let exited = child
                .try_wait()
                .map_err(|err| LaunchFailure::unconfirmed(install_error(err)))?;
            // Read after polling the waiter so a status written just before process exit cannot be missed.
            let phase = startup_state(previous).map_err(LaunchFailure::unconfirmed)?;
            if phase == StartupState::Ready {
                // Only stop the `/usr/bin/open -W` waiter. ClipboardX is a separate application process.
                if exited.is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
                return Ok(());
            }
            if let Some(status) = exited {
                let reason = startup_error(previous).unwrap_or_else(|| {
                    format!("ClipboardX exited before confirming startup ({status}, {phase:?})")
                });
                let error = install_error(reason);
                return Err(if status.success() {
                    LaunchFailure::unconfirmed(error)
                } else {
                    LaunchFailure::rejected(error)
                });
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(LaunchFailure::unconfirmed(install_error(format!(
                    "ClipboardX did not confirm startup within {}s ({phase:?})",
                    STARTUP_CONFIRM_TIMEOUT.as_secs()
                ))));
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn relaunch_after_failure(
        installed: &Path,
        launch: impl Fn(&Path, Option<&Path>) -> Result<(), LaunchFailure>,
    ) {
        if let Err(err) = launch(installed, None) {
            tracing::error!(error = %err.error, "could not reopen ClipboardX after update failure");
        }
    }

    fn cleanup_claimed_stage(installed: &Path, staged: &Path) {
        if let Err(err) = remove_claimed_stage(installed, staged) {
            tracing::warn!(error = %err, "could not clean up ClipboardX update staging directory");
        }
    }

    fn retained_bundle_error(error: UpdaterError, previous: &Path) -> InstallFailure {
        InstallFailure {
            error,
            previous: Some(previous.to_owned()),
        }
    }

    fn show_recovery(locale: Option<&str>, error: &UpdaterError, previous: &Path) {
        let (title, message, reveal) = format_recovery_dialog(locale, error, previous);
        match clipboardx_platform::show_native_confirm_dialog(&title, &message, &reveal) {
            Ok(true) => {
                if let Err(err) =
                    clipboardx_platform::reveal_file_in_os(&previous.to_string_lossy())
                {
                    tracing::warn!(error = %err, "could not reveal previous ClipboardX application");
                }
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(error = %err, "could not display ClipboardX update recovery");
            }
        }
    }

    fn state_path(staged: &Path) -> Result<PathBuf, UpdaterError> {
        Ok(stage_directory(staged)?.join(STARTUP_STATE))
    }

    fn stage_directory(staged: &Path) -> Result<&Path, UpdaterError> {
        staged
            .parent()
            .ok_or_else(|| install_error("missing update staging directory"))
    }

    fn active_link(installed: &Path) -> Result<PathBuf, UpdaterError> {
        let parent = installed
            .parent()
            .ok_or_else(|| install_error("missing application directory"))?;
        Ok(parent.join(format!("{}active", stage_prefix(installed))))
    }

    fn installation_stages(installed: &Path) -> Result<Vec<PathBuf>, UpdaterError> {
        let parent = installed
            .parent()
            .ok_or_else(|| install_error("missing application directory"))?;
        let prefix = stage_prefix(installed);
        let mut directories = Vec::new();
        for entry in fs::read_dir(parent).map_err(install_error)? {
            let entry = entry.map_err(install_error)?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
                && entry.file_type().map_err(install_error)?.is_dir()
            {
                directories.push(entry.path());
            }
        }
        Ok(directories)
    }

    fn discard_unclaimed(directory: &Path) -> io::Result<()> {
        if !is_real_directory(directory) {
            return Ok(());
        }
        match fs::symlink_metadata(directory.join(STARTUP_STATE)) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => fs::remove_dir_all(directory),
            Ok(_) => Ok(()),
            Err(err) => Err(err),
        }
    }

    fn discard_confirmed(directory: &Path) -> io::Result<()> {
        let lock = match open_installer_lock(directory) {
            Ok(lock) => lock,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        match lock.try_lock() {
            Ok(()) => {
                let _guard = InstallerLock(lock);
                if matches!(
                    startup_state(&directory.join(APP_NAME)),
                    Ok(StartupState::Ready)
                ) {
                    fs::remove_dir_all(directory)?;
                }
                Ok(())
            }
            Err(fs::TryLockError::WouldBlock) => Ok(()),
            Err(fs::TryLockError::Error(err)) => Err(err),
        }
    }

    fn open_installer_lock(directory: &Path) -> io::Result<fs::File> {
        fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(directory.join(INSTALLER_LOCK))
    }

    fn is_real_directory(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
    }

    fn plist_value(info: &Path, key: &str) -> Result<String, UpdaterError> {
        let value = run_tool(
            Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(info),
        )?;
        Ok(String::from_utf8_lossy(&value).trim().to_owned())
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

    #[cfg(test)]
    mod macos_tests {
        use std::cell::Cell;
        use std::error::Error;
        use std::fs::{self, File};
        use std::os::unix::fs::PermissionsExt;
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{Arc, OnceLock, mpsc};
        use std::time::{SystemTime, UNIX_EPOCH};

        use clipboardx_model::UpdateReleaseInfo;
        use ed25519_dalek::{Signer, SigningKey};
        use sha2::{Digest, Sha256};

        use super::*;
        use crate::{canonical_asset_signing_bytes, current_platform_key, verify_staged_file};

        type TestResult<T = ()> = Result<T, Box<dyn Error>>;

        struct Fixture {
            root: PathBuf,
            installed: PathBuf,
        }

        impl Fixture {
            fn new() -> TestResult<Self> {
                static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);
                let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
                let id = NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed);
                let root = std::env::temp_dir().canonicalize()?.join(format!(
                    "clipboardx-macos-upgrade-{}-{stamp}-{id}",
                    std::process::id()
                ));
                fs::create_dir(&root)?;
                let fixture = Self {
                    installed: root.join("Renamed ClipboardX.app"),
                    root,
                };
                make_bundle(&fixture.installed, "1.0.0")?;
                let release = fixture.root.join("release/ClipboardX.app");
                make_bundle(&release, "2.0.0")?;
                let zip = fixture.root.join("release.zip");
                assert!(
                    Command::new("/usr/bin/ditto")
                        .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
                        .arg(&release)
                        .arg(&zip)
                        .status()?
                        .success()
                );
                Ok(fixture)
            }

            fn stage(&self) -> TestResult<Arc<StagedBundle>> {
                let zip = self.root.join("release.zip");
                let key = SigningKey::from_bytes(&[37; 32]);
                let sha256_hex = hex::encode(Sha256::digest(fs::read(&zip)?));
                let signature =
                    canonical_asset_signing_bytes("2.0.0", current_platform_key(), &sha256_hex);
                let info = UpdateReleaseInfo {
                    version: "2.0.0".to_owned(),
                    published_at: String::new(),
                    release_url: String::new(),
                    notes: String::new(),
                    download_url: String::new(),
                    signature_hex: hex::encode(key.sign(&signature).to_bytes()),
                    sha256_hex,
                };
                let staged = verify_staged_file(
                    &zip,
                    &info,
                    &self.root.join("downloads"),
                    &hex::encode(key.verifying_key().to_bytes()),
                    current_platform_key(),
                    &self.executable(),
                )?;
                let bundle = staged
                    .macos_bundle()
                    .ok_or("macOS release was staged as a single executable")?;
                Ok(bundle)
            }

            fn executable(&self) -> PathBuf {
                self.installed.join("Contents/MacOS/ClipboardX")
            }

            fn lock(&self) -> Option<InstallerLock> {
                let lock = File::options()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(self.root.join("instance.lock"))
                    .ok()?;
                lock.try_lock().ok()?;
                Some(InstallerLock(lock))
            }
        }

        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }

        fn fixture_executable_bytes() -> TestResult<Vec<u8>> {
            static STUB_MACHO: OnceLock<Vec<u8>> = OnceLock::new();
            if let Some(cached) = STUB_MACHO.get() {
                return Ok(cached.clone());
            }
            let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "clipboardx-macos-stub-{}-{stamp}",
                std::process::id()
            ));
            fs::create_dir_all(&dir)?;
            let src = dir.join("stub.c");
            let bin = dir.join("stub");
            fs::write(&src, "int main(void) { return 0; }\n")?;
            let compiled = Command::new("/usr/bin/cc")
                .arg(&src)
                .arg("-o")
                .arg(&bin)
                .status();
            let bytes = match compiled {
                Ok(status) if status.success() => fs::read(&bin)?,
                _ => b"#!/bin/sh\nexit 0\n".to_vec(),
            };
            let _ = fs::remove_dir_all(&dir);
            let _ = STUB_MACHO.set(bytes.clone());
            Ok(bytes)
        }

        fn make_bundle(bundle: &Path, version: &str) -> TestResult {
            let contents = bundle.join("Contents");
            let executable = contents.join("MacOS/ClipboardX");
            fs::create_dir_all(contents.join("MacOS"))?;
            fs::create_dir(contents.join("Resources"))?;
            // Avoid copying `/usr/bin/true` on Apple Silicon macOS 15: system binaries ship with
            // an `arm64e` slice that AMFI kills with SIGKILL once ad-hoc re-signed via `codesign`.
            fs::write(&executable, fixture_executable_bytes()?)?;
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o755))?;
            fs::write(contents.join("Resources/version.txt"), version)?;
            fs::write(
                contents.join("Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>dev.clipboardx.app</string>
<key>CFBundleExecutable</key><string>ClipboardX</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>v{version}</string>
</dict></plist>"#
                ),
            )?;
            assert!(
                Command::new("/usr/bin/codesign")
                    .args(["--force", "--sign", "-"])
                    .arg(bundle)
                    .status()?
                    .success()
            );
            Ok(())
        }

        fn start_fixture(bundle: &Path, version: &str) -> Result<(), LaunchFailure> {
            verify_bundle(bundle, version).map_err(LaunchFailure::unconfirmed)?;
            let status = Command::new(bundle.join("Contents/MacOS/ClipboardX"))
                .status()
                .map_err(|err| LaunchFailure::rejected(install_error(err)))?;
            assert!(status.success());
            Ok(())
        }

        #[test]
        fn installs_the_signed_bundle_after_the_old_instance_releases_its_lock() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            let old = fixture
                .lock()
                .ok_or("could not acquire test application lock")?;
            let (release, quit) = mpsc::channel();
            let exiting = thread::spawn(move || {
                quit.recv_timeout(Duration::from_secs(5))?;
                drop(old);
                Ok::<_, mpsc::RecvTimeoutError>(())
            });
            let mut observed_lock = false;
            install_and_launch(
                &fixture.installed,
                staged.path(),
                "2.0.0",
                || {
                    let lock = fixture.lock();
                    if lock.is_none() && !observed_lock {
                        assert!(verify_bundle(&fixture.installed, "1.0.0").is_ok());
                        observed_lock = true;
                        assert!(release.send(()).is_ok());
                    }
                    lock
                },
                |installed, previous| {
                    assert_eq!(previous, Some(staged.path()));
                    assert!(fixture.lock().is_some());
                    start_fixture(installed, "2.0.0")?;
                    verify_bundle(staged.path(), "1.0.0").map_err(LaunchFailure::unconfirmed)?;
                    set_startup_state(staged.path(), StartupState::Ready)
                        .map_err(LaunchFailure::unconfirmed)
                },
            )
            .map_err(|failure| failure.error)?;
            assert!(observed_lock);
            exiting
                .join()
                .map_err(|_| "test application failed to quit")??;
            assert_eq!(
                fs::read_to_string(fixture.installed.join("Contents/Resources/version.txt"))?,
                "2.0.0"
            );
            assert!(!staged.path().exists());
            Ok(())
        }

        #[test]
        fn reopens_the_previous_bundle_when_relaunch_fails() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            let reopened = Cell::new(false);
            let result = install_and_launch(
                &fixture.installed,
                staged.path(),
                "2.0.0",
                || fixture.lock(),
                |app, previous| {
                    if previous.is_some() {
                        verify_bundle(app, "2.0.0").map_err(LaunchFailure::unconfirmed)?;
                        return Err(LaunchFailure::rejected(install_error(
                            "injected launch failure",
                        )));
                    }
                    start_fixture(app, "1.0.0")?;
                    reopened.set(true);
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert!(reopened.get());
            verify_bundle(&fixture.installed, "1.0.0")?;
            assert!(!staged.path().exists());
            Ok(())
        }

        #[test]
        fn leaves_the_installed_bundle_intact_when_staged_signature_is_invalid() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            fs::write(
                staged.path().join("Contents/Resources/version.txt"),
                "tampered",
            )?;
            let result = install_and_launch(
                &fixture.installed,
                staged.path(),
                "2.0.0",
                || fixture.lock(),
                |app, previous| {
                    assert!(previous.is_none());
                    start_fixture(app, "1.0.0")
                },
            );
            assert!(result.is_err());
            verify_bundle(&fixture.installed, "1.0.0")?;
            Ok(())
        }

        #[test]
        fn restores_the_old_bundle_after_an_accepted_launch_fails_before_opening_data() -> TestResult
        {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            let reopened = Cell::new(false);
            let result = install_and_launch(
                &fixture.installed,
                staged.path(),
                "2.0.0",
                || fixture.lock(),
                |app, previous| {
                    if let Some(previous) = previous {
                        set_startup_state(previous, StartupState::FailedBeforeData)
                            .map_err(LaunchFailure::unconfirmed)?;
                        return wait_for_startup(accepted_launch()?, previous);
                    }
                    start_fixture(app, "1.0.0")?;
                    reopened.set(true);
                    Ok(())
                },
            );
            assert!(result.is_err());
            assert!(reopened.get());
            assert!(!staged.path().exists());
            Ok(())
        }

        #[test]
        fn retains_recovery_when_the_new_app_started_opening_data() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            let result = install_and_launch(
                &fixture.installed,
                staged.path(),
                "2.0.0",
                || fixture.lock(),
                |app, previous| {
                    let previous = previous.ok_or_else(|| {
                        LaunchFailure::unconfirmed(install_error(
                            "must not relaunch the old version",
                        ))
                    })?;
                    let active = active_staged_bundle(app).map_err(LaunchFailure::unconfirmed)?;
                    assert_eq!(active.as_deref(), Some(previous));
                    set_startup_state(previous, StartupState::OpeningData)
                        .map_err(LaunchFailure::unconfirmed)?;
                    record_startup_error(previous, "fixture database initialization failed")
                        .map_err(LaunchFailure::unconfirmed)?;
                    wait_for_startup(accepted_launch()?, previous)
                },
            );
            let Err(failure) = result else {
                return Err("the failed update was reported as successful".into());
            };
            assert_eq!(failure.previous.as_deref(), Some(staged.path()));
            assert!(
                failure
                    .error
                    .to_string()
                    .contains("fixture database initialization failed")
            );
            verify_bundle(&fixture.installed, "2.0.0")?;
            verify_bundle(staged.path(), "1.0.0")?;
            Ok(())
        }

        #[test]
        fn waits_for_confirmation_while_the_app_is_still_running() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            set_startup_state(staged.path(), StartupState::Waiting)?;
            let waiting_path = staged.path().to_owned();
            let app = thread::spawn(move || {
                thread::sleep(Duration::from_millis(250));
                set_startup_state(&waiting_path, StartupState::Ready)
            });
            let waiter = Command::new("/bin/sleep").arg("5").spawn()?;
            wait_for_startup(waiter, staged.path()).map_err(|failure| failure.error)?;
            app.join().map_err(|_| "test startup task failed")??;
            assert_eq!(startup_state(staged.path())?, StartupState::Ready);
            Ok(())
        }

        fn accepted_launch() -> Result<Child, LaunchFailure> {
            Command::new("/usr/bin/true")
                .spawn()
                .map_err(|err| LaunchFailure::rejected(install_error(err)))
        }

        #[test]
        fn discarded_download_is_removed_when_its_last_reference_goes_away() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            let path = staged.path().to_owned();
            let snapshot = Arc::clone(&staged);
            drop(staged);
            assert!(path.exists());
            drop(snapshot);
            assert!(!path.exists());
            let retry = fixture.stage()?;
            verify_bundle(retry.path(), "2.0.0")?;
            Ok(())
        }

        #[test]
        fn next_startup_reclaims_abandoned_downloads_and_keeps_claimed_stages() -> TestResult {
            let fixture = Fixture::new()?;
            let abandoned = fixture.stage()?;
            claim_stage(abandoned.path())?;
            let orphan = abandoned.path().to_owned();
            drop(abandoned);
            unclaim_stage(&orphan)?;

            let claimed = fixture.stage()?;
            claim_stage(claimed.path())?;
            let protected = claimed.path().to_owned();
            drop(claimed);
            discard_abandoned_downloads(&fixture.installed)?;
            assert!(!orphan.exists());
            assert!(protected.exists());
            Ok(())
        }

        #[test]
        fn finds_the_active_update_without_listing_the_application_parent() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            let _installer = activate_stage(&fixture.installed, staged.path())?;

            let permissions = fs::metadata(&fixture.root)?.permissions();
            fs::set_permissions(&fixture.root, fs::Permissions::from_mode(0o111))?;
            let active = active_staged_bundle(&fixture.installed);
            let listing = fs::read_dir(&fixture.root);
            fs::set_permissions(&fixture.root, permissions)?;

            assert_eq!(active?.as_deref(), Some(staged.path()));
            if let Err(err) = listing {
                assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            }
            Ok(())
        }

        #[test]
        fn next_startup_retries_ready_cleanup_after_the_installer_exits() -> TestResult {
            let fixture = Fixture::new()?;
            let staged = fixture.stage()?;
            claim_stage(staged.path())?;
            let installer = activate_stage(&fixture.installed, staged.path())?;
            set_startup_state(staged.path(), StartupState::Ready)?;
            let directory = staged
                .path()
                .parent()
                .ok_or("missing test stage directory")?;

            discard_abandoned_downloads(&fixture.installed)?;
            assert!(directory.exists());

            drop(installer);
            fs::remove_file(staged.path().join("Contents/Info.plist"))?;
            discard_abandoned_downloads(&fixture.installed)?;
            assert!(!directory.exists());
            assert!(active_staged_bundle(&fixture.installed)?.is_none());
            assert!(fs::symlink_metadata(active_link(&fixture.installed)?).is_err());
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
pub use platform::{
    InstallerLock, StagedBundle, activate_stage, active_staged_bundle, claim_stage,
    cleanup_dangling_active_link, deactivate_stage, discard_abandoned_downloads, handoff,
    installed_bundle, record_startup_error, remove_claimed_stage, run_installer, set_startup_state,
    startup_error, startup_state, unclaim_stage, validate_stage_path, verify_bundle,
};

#[cfg(target_os = "macos")]
pub(crate) use platform::stage_bundle;

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    #[test]
    fn startup_state_roundtrips_and_rejects_corrupt_bytes() {
        for state in [
            StartupState::Reserved,
            StartupState::Waiting,
            StartupState::OpeningData,
            StartupState::Ready,
            StartupState::FailedBeforeData,
        ] {
            let decoded = StartupState::from_bytes(state.as_bytes());
            assert_eq!(decoded.ok(), Some(state));
        }
        assert!(StartupState::from_bytes(b"corrupt").is_err());
    }

    #[test]
    fn detects_app_translocation_paths() {
        assert!(is_app_translocated(Path::new(
            "/private/var/folders/xx/abc/T/AppTranslocation/1234-5678/d/ClipboardX.app/Contents/MacOS/ClipboardX"
        )));
        assert!(!is_app_translocated(Path::new(
            "/Applications/ClipboardX.app/Contents/MacOS/ClipboardX"
        )));
    }

    #[test]
    fn parses_install_and_start_cli_args_with_or_without_argv0() {
        let with_argv0 = vec![
            "/Applications/ClipboardX.app/Contents/MacOS/ClipboardX".to_owned(),
            INSTALL_ARG.to_owned(),
            "/Applications/.clipboardx-update-1/ClipboardX.app".to_owned(),
            "0.7.0".to_owned(),
            "zh-CN".to_owned(),
            "/Users/demo/Library/Application Support/ClipboardX".to_owned(),
        ];
        let parsed = parse_install_cli_args(&with_argv0);
        assert_eq!(
            parsed,
            Some(MacOsInstallArgs {
                staged: Some("/Applications/.clipboardx-update-1/ClipboardX.app".to_owned()),
                version: Some("0.7.0".to_owned()),
                locale: Some("zh-CN".to_owned()),
                data_dir: Some(PathBuf::from(
                    "/Users/demo/Library/Application Support/ClipboardX"
                )),
            })
        );

        let without_argv0 = vec![
            INSTALL_ARG.to_owned(),
            "/tmp/stage/ClipboardX.app".to_owned(),
            "0.7.0".to_owned(),
        ];
        let parsed_short = parse_install_cli_args(&without_argv0);
        assert_eq!(
            parsed_short,
            Some(MacOsInstallArgs {
                staged: Some("/tmp/stage/ClipboardX.app".to_owned()),
                version: Some("0.7.0".to_owned()),
                locale: None,
                data_dir: None,
            })
        );

        assert!(
            parse_install_cli_args(&["ClipboardX".to_owned(), "--minimized".to_owned()]).is_none()
        );

        let start_os = vec![
            OsString::from("ClipboardX"),
            OsString::from(START_ARG),
            OsString::from("/Applications/.clipboardx-update-1/ClipboardX.app"),
        ];
        assert_eq!(
            parse_start_cli_arg(&start_os),
            Some(PathBuf::from(
                "/Applications/.clipboardx-update-1/ClipboardX.app"
            ))
        );
        assert_eq!(
            parse_start_cli_arg(&[OsString::from(START_ARG), OsString::from("/tmp/s")]),
            Some(PathBuf::from("/tmp/s"))
        );
    }

    #[test]
    fn rollback_decision_matrix_protects_opened_databases() {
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
            Some(StartupState::Waiting),
            false,
            true
        ));
        assert!(!can_restore_after_launch_failure(
            Some(StartupState::OpeningData),
            true,
            true
        ));
        assert!(!can_restore_after_launch_failure(
            Some(StartupState::OpeningData),
            false,
            true
        ));
        assert!(!can_restore_after_launch_failure(
            Some(StartupState::Ready),
            true,
            true
        ));
        assert!(!can_restore_after_launch_failure(None, true, true));
        assert!(!can_restore_after_launch_failure(
            Some(StartupState::FailedBeforeData),
            true,
            false
        ));
    }

    #[test]
    fn waits_for_lock_handoff_and_respects_timeout() {
        let attempts = AtomicUsize::new(0);
        let acquired = wait_for_instance_lock(
            || {
                let n = attempts.fetch_add(1, Ordering::Relaxed);
                if n >= 2 { Some("lock-token") } else { None }
            },
            Duration::from_secs(2),
        );
        assert_eq!(acquired, Some("lock-token"));
        assert!(attempts.load(Ordering::Relaxed) >= 3);

        let timed_out = wait_for_instance_lock(|| Option::<()>::None, Duration::from_millis(80));
        assert!(timed_out.is_none());
    }

    #[test]
    fn formats_localized_recovery_copy_and_validates_active_symlink_names() {
        let err = UpdaterError::Install("db migration failed".to_owned());
        let prev = Path::new("/Applications/.clipboardx-update-abc/ClipboardX.app");

        let (zh_title, zh_msg, zh_btn) = format_recovery_dialog(Some("zh-CN"), &err, prev);
        assert_eq!(zh_title, "ClipboardX 未能完成更新");
        assert!(zh_msg.contains("db migration failed"));
        assert!(zh_msg.contains("ClipboardX.app"));
        assert_eq!(zh_btn, "在 Finder 中显示");

        let (en_title, en_msg, en_btn) = format_recovery_dialog(Some("en-US"), &err, prev);
        assert_eq!(en_title, "ClipboardX could not finish updating");
        assert!(en_msg.contains("db migration failed"));
        assert_eq!(en_btn, "Show in Finder");

        let installed = Path::new("/Applications/ClipboardX.app");
        let valid_name = format!("{}1234-9999", stage_prefix(installed));
        assert!(is_valid_active_target_name(
            installed,
            Path::new(&valid_name)
        ));
        assert!(!is_valid_active_target_name(
            installed,
            Path::new("../escape")
        ));
        assert!(!is_valid_active_target_name(
            installed,
            Path::new("unrelated-dir")
        ));
    }
}
