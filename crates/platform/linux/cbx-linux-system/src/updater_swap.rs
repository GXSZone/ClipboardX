//! Linux self-update strategy detection, atomic binary/AppImage replacement with rollback
//! and `0o755` executable permissions, and `renameat2(RENAME_EXCHANGE)` directory swapping.

use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{SelfUpdateStrategy, UpdateApplyResult, UpdaterError};

fn next_temp_id() -> (u32, u64) {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);
    (std::process::id(), NEXT_SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Probes whether `dir` accepts new file creation by the running user.
pub fn is_directory_writable(dir: &Path) -> bool {
    let (pid, seq) = next_temp_id();
    let probe = dir.join(format!(".clipboardx-update-probe-{pid}-{seq}"));
    match File::create_new(&probe) {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn is_writable_appimage_target(appimage_path: &Path) -> bool {
    let Ok(meta) = fs::metadata(appimage_path) else {
        return false;
    };
    if !meta.is_file() || meta.permissions().readonly() {
        return false;
    }
    appimage_path.parent().is_some_and(is_directory_writable)
}

/// Pure Linux self-update strategy classifier covering Flatpak/Snap sandboxes, AppImage,
/// FUSE mounts (`/.mount_`), and writable standalone binaries.
pub fn detect_linux_strategy(
    exe_path: &Path,
    flatpak_info_exists: bool,
    flatpak_id: Option<&OsStr>,
    snap: Option<&OsStr>,
    appimage: Option<&Path>,
) -> SelfUpdateStrategy {
    let non_empty = |val: Option<&OsStr>| val.is_some_and(|v| !v.is_empty());
    if flatpak_info_exists || non_empty(flatpak_id) || non_empty(snap) {
        return SelfUpdateStrategy::ExternalManual;
    }

    if let Some(appimage_path) = appimage.filter(|p| !p.as_os_str().is_empty()) {
        return if is_writable_appimage_target(appimage_path) {
            SelfUpdateStrategy::LinuxAppImageSwap
        } else {
            SelfUpdateStrategy::ExternalManual
        };
    }

    if exe_path.to_string_lossy().contains("/.mount_") {
        return SelfUpdateStrategy::ExternalManual;
    }

    let Some(parent) = exe_path.parent() else {
        return SelfUpdateStrategy::ExternalManual;
    };
    if is_directory_writable(parent) {
        SelfUpdateStrategy::AtomicBinarySwap
    } else {
        SelfUpdateStrategy::ExternalManual
    }
}

/// Detects the live Linux update strategy for `current_exe`.
pub fn detect_update_strategy(current_exe: &Path) -> SelfUpdateStrategy {
    let flatpak_info_exists = Path::new("/.flatpak-info").exists();
    let flatpak_id = std::env::var_os("FLATPAK_ID");
    let snap = std::env::var_os("SNAP");
    let appimage = std::env::var_os("APPIMAGE").map(PathBuf::from);
    detect_linux_strategy(
        current_exe,
        flatpak_info_exists,
        flatpak_id.as_deref(),
        snap.as_deref(),
        appimage.as_deref(),
    )
}

/// Computes the `.old` backup path adjacent to `target`.
pub fn backup_path_for(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("clipboardx-app");
    target.with_file_name(format!("{name}.old"))
}

/// Removes any stale `.old` backup left over from a prior atomic replacement.
pub fn cleanup_stale_backup(target: &Path) {
    let backup = backup_path_for(target);
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
}

fn existing_unix_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).ok().map(|m| m.permissions().mode())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn ensure_executable_permissions(
    path: &Path,
    preserved_mode: Option<u32>,
) -> Result<(), UpdaterError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Preserve original mode when available while guaranteeing `0o755` executable bits.
        let mode = preserved_mode
            .map(|m| (m & 0o7777) | 0o755)
            .unwrap_or(0o755);
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
            .map_err(|err| UpdaterError::Install(format!("chmod 0o755 failed: {err}")))?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, preserved_mode);
    }
    Ok(())
}

fn copy_then_atomic_rename(staged_binary: &Path, target_binary: &Path) -> io::Result<()> {
    let name = target_binary
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("clipboardx-app");
    let (pid, seq) = next_temp_id();
    let temp_target = target_binary.with_file_name(format!(".{name}.new-{pid}-{seq}"));
    let _ = fs::remove_file(&temp_target);

    let copy_res = (|| -> io::Result<()> {
        let mut src = File::open(staged_binary)?;
        let mut dst = File::create(&temp_target)?;
        io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        Ok(())
    })();

    if let Err(err) = copy_res {
        let _ = fs::remove_file(&temp_target);
        return Err(err);
    }

    if let Err(err) = fs::rename(&temp_target, target_binary) {
        let _ = fs::remove_file(&temp_target);
        return Err(err);
    }

    let _ = fs::remove_file(staged_binary);
    Ok(())
}

/// Atomically replaces `target_binary` with `staged_binary`, maintaining a `.old` backup,
/// rolling back cleanly on failure, and enforcing `0o755` executable permissions on Unix.
pub fn apply_atomic_binary_replacement(
    staged_binary: &Path,
    target_binary: &Path,
) -> Result<PathBuf, UpdaterError> {
    let meta = fs::metadata(staged_binary)
        .map_err(|err| UpdaterError::Install(format!("staged binary inaccessible: {err}")))?;
    if meta.len() == 0 {
        return Err(UpdaterError::Install("staged binary is empty".to_owned()));
    }

    let original_mode = existing_unix_mode(target_binary);
    let backup_path = backup_path_for(target_binary);
    let _ = fs::remove_file(&backup_path);

    let had_target = target_binary.exists();
    if had_target {
        fs::rename(target_binary, &backup_path).map_err(|err| {
            UpdaterError::Install(format!(
                "cannot move current executable aside (check folder write permissions): {err}"
            ))
        })?;
    }

    let write_res = match fs::rename(staged_binary, target_binary) {
        Ok(()) => Ok(()),
        Err(_) => copy_then_atomic_rename(staged_binary, target_binary),
    };

    if let Err(err) = write_res {
        if had_target && backup_path.exists() {
            let _ = fs::rename(&backup_path, target_binary);
        }
        return Err(UpdaterError::Install(format!(
            "failed to install updated binary: {err}"
        )));
    }

    if let Err(err) = ensure_executable_permissions(target_binary, original_mode) {
        if had_target && backup_path.exists() {
            let _ = fs::remove_file(target_binary);
            let _ = fs::rename(&backup_path, target_binary);
        }
        return Err(err);
    }

    Ok(backup_path)
}

/// Applies an already-verified update artifact using the detected Linux update strategy.
pub fn apply_verified_update(
    staged_artifact: &Path,
    current_exe: &Path,
    release_url: &str,
) -> Result<UpdateApplyResult, UpdaterError> {
    let strategy = detect_update_strategy(current_exe);
    let target = match strategy {
        SelfUpdateStrategy::ExternalManual | SelfUpdateStrategy::MacOsAppBundleTransaction => {
            return Ok(UpdateApplyResult::ManualOpenRequired {
                release_url: release_url.to_owned(),
            });
        }
        SelfUpdateStrategy::LinuxAppImageSwap => std::env::var_os("APPIMAGE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                UpdaterError::Install(
                    "APPIMAGE environment variable is missing for AppImage update".to_owned(),
                )
            })?,
        SelfUpdateStrategy::AtomicBinarySwap => current_exe.to_path_buf(),
    };

    let backup = apply_atomic_binary_replacement(staged_artifact, &target)?;
    // Clean up backup after spawning the replacement; if spawn fails keep backup for diagnostics.
    if Command::new(&target).spawn().is_ok() {
        let _ = fs::remove_file(&backup);
    }

    Ok(UpdateApplyResult::RestartRequired { strategy })
}

fn build_swap_backup_path(a: &Path) -> io::Result<PathBuf> {
    let parent = a.parent().unwrap_or_else(|| Path::new("."));
    let base_name = a.file_name().and_then(|n| n.to_str()).unwrap_or("dir");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for _ in 0..16 {
        let (pid, seq) = next_temp_id();
        let candidate = parent.join(format!(".{base_name}.cbx-swap-{pid}-{nanos}-{seq}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary directory swap path",
    ))
}

/// Exchanges two existing directories with two-phase rollback protection on the same filesystem.
pub fn swap_directories_with_rollback(a: &Path, b: &Path) -> io::Result<()> {
    if !a.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("source directory does not exist: {}", a.display()),
        ));
    }
    if !b.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("target directory does not exist: {}", b.display()),
        ));
    }
    if !a.is_dir() || !b.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "atomic_swap_directories requires both paths to be directories",
        ));
    }
    if a == b {
        return Ok(());
    }

    let backup = build_swap_backup_path(a)?;
    fs::rename(a, &backup)?;

    if let Err(err) = fs::rename(b, a) {
        if let Err(rollback_err) = fs::rename(&backup, a) {
            tracing::error!(error = %rollback_err, "failed to roll back directory swap step 1");
        }
        return Err(err);
    }

    if let Err(err) = fs::rename(&backup, b) {
        if let Err(rb_b) = fs::rename(a, b) {
            tracing::error!(error = %rb_b, "failed to roll back directory swap step 2 (restore b)");
        } else if let Err(rb_a) = fs::rename(&backup, a) {
            tracing::error!(error = %rb_a, "failed to roll back directory swap step 2 (restore a)");
        }
        return Err(err);
    }

    Ok(())
}

#[cfg(target_os = "linux")]
fn try_renameat2_exchange(a: &Path, b: &Path) -> io::Result<bool> {
    use std::ffi::{CString, c_char, c_int, c_uint, c_void};
    use std::ptr::null_mut;
    use std::sync::OnceLock;

    const AT_FDCWD: c_int = -100;
    const RENAME_EXCHANGE: c_uint = 2;

    unsafe extern "C" {
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    type RenameAt2Fn =
        unsafe extern "C" fn(c_int, *const c_char, c_int, *const c_char, c_uint) -> c_int;
    static RENAMEAT2: OnceLock<Option<RenameAt2Fn>> = OnceLock::new();

    let Some(renameat2_fn) = *RENAMEAT2.get_or_init(|| {
        // SAFETY: Looks up optional glibc 2.28+ `renameat2` from `RTLD_DEFAULT`.
        unsafe {
            let sym = dlsym(null_mut(), c"renameat2".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut c_void, RenameAt2Fn>(sym))
            }
        }
    }) else {
        return Ok(false);
    };

    let Ok(a_cstr) = CString::new(a.as_os_str().as_encoded_bytes()) else {
        return Ok(false);
    };
    let Ok(b_cstr) = CString::new(b.as_os_str().as_encoded_bytes()) else {
        return Ok(false);
    };

    // SAFETY: Both `a_cstr` and `b_cstr` are valid NUL-terminated path strings.
    let rc = unsafe {
        renameat2_fn(
            AT_FDCWD,
            a_cstr.as_ptr(),
            AT_FDCWD,
            b_cstr.as_ptr(),
            RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        return Ok(true);
    }

    let err = io::Error::last_os_error();
    match err.kind() {
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => Ok(false),
        _ if matches!(err.raw_os_error(), Some(22 | 38 | 95)) => Ok(false),
        _ => Err(err),
    }
}

/// Atomically swaps directories `a` and `b`, preferring Linux `renameat2(RENAME_EXCHANGE)`
/// and falling back to rollback-guarded rename.
pub fn atomic_swap_directories(a: &Path, b: &Path) -> io::Result<()> {
    if !a.exists() || !b.exists() {
        return swap_directories_with_rollback(a, b);
    }
    if !a.is_dir() || !b.is_dir() {
        return swap_directories_with_rollback(a, b);
    }
    if a == b {
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    if try_renameat2_exchange(a, b)? {
        return Ok(());
    }

    swap_directories_with_rollback(a, b)
}
