//! Zero-GUI shared runtime primitives reused verbatim by both `clipboardx-daemon` and `clipboardx`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cbx_engine::{AppPaths, is_high_confidence_secret_text, matches_any_ignore_regex};
use cbx_model::{AppConfig, ClipboardPayload, ClipboardXError};

static INITIAL_LAUNCH_EXE: OnceLock<PathBuf> = OnceLock::new();
static PENDING_RELAUNCH_TARGET: Mutex<Option<Option<PathBuf>>> = Mutex::new(None);

/// Snapshots the initial executable path at startup before any in-place atomic self-update rename
/// can redirect `/proc/self/exe` to a `.cbx-prev` backup inode.
pub fn record_initial_launch_executable() {
    let _ = INITIAL_LAUNCH_EXE.get_or_init(|| {
        std::env::current_exe()
            .map(strip_cbx_prev_backup_suffix)
            .unwrap_or_default()
    });
}

/// Returns the startup-snapshotted executable path if valid.
pub fn initial_launch_executable() -> Option<PathBuf> {
    INITIAL_LAUNCH_EXE
        .get()
        .filter(|p| !p.as_os_str().is_empty())
        .cloned()
}

/// Strips a trailing `.cbx-prev` atomic-update backup suffix so relaunch resolution always targets
/// the live installed executable path rather than a renamed backup inode.
pub fn strip_cbx_prev_backup_suffix(candidate: PathBuf) -> PathBuf {
    let Some(file_name) = candidate.file_name().and_then(|n| n.to_str()) else {
        return candidate;
    };
    if let Some(live_name) = file_name.strip_suffix(".cbx-prev")
        && !live_name.is_empty()
    {
        return candidate.with_file_name(live_name);
    }
    candidate
}

/// Resolves the sibling GPUI worker executable when invoked from the zero-GPU thin daemon:
/// - `<stem>-daemon` / `<stem>-daemon.exe` -> `<stem>` / `<stem>.exe` (Linux / target output)
/// - `<stem>` (e.g. `ClipboardX` inside `ClipboardX.app/Contents/MacOS`) -> `<stem>-ui`
///
/// Falls back to `current_exe` for single-binary installations.
pub fn resolve_sibling_ui_binary(current_exe: &Path) -> PathBuf {
    let Some(file_name) = current_exe.file_name().and_then(|n| n.to_str()) else {
        return current_exe.to_path_buf();
    };
    let candidate_name = if let Some(prefix) = file_name.strip_suffix("-daemon") {
        prefix.to_owned()
    } else if let Some(prefix) = file_name.strip_suffix("-daemon.exe") {
        format!("{prefix}.exe")
    } else if file_name.ends_with("-ui") || file_name.ends_with("-ui.exe") {
        return current_exe.to_path_buf();
    } else if let Some(stem) = file_name.strip_suffix(".exe") {
        format!("{stem}-ui.exe")
    } else {
        format!("{file_name}-ui")
    };
    let candidate = current_exe.with_file_name(candidate_name);
    if candidate.is_file() {
        candidate
    } else {
        current_exe.to_path_buf()
    }
}

/// Arms a clean process relaunch to execute after the main loop exits and startup-session,
/// rolling-log, and single-instance locks have all been dropped, optionally targeting a specific
/// atomically replaced executable or AppImage path.
pub fn request_relaunch_on_exit(target_exe: Option<PathBuf>) {
    let cleaned = target_exe
        .filter(|p| !p.as_os_str().is_empty())
        .map(strip_cbx_prev_backup_suffix);
    if let Ok(mut slot) = PENDING_RELAUNCH_TARGET.lock() {
        match (&*slot, cleaned) {
            (_, Some(explicit)) => *slot = Some(Some(explicit)),
            (Some(Some(_)), None) => {}
            _ => *slot = Some(None),
        }
    }
}

/// Atomically consumes the pending exit-relaunch request, returning `Some(explicit_target)` when
/// a relaunch is armed or `None` when exiting normally.
pub fn take_relaunch_request_on_exit() -> Option<Option<PathBuf>> {
    PENDING_RELAUNCH_TARGET
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
}

/// Evaluates whether a newly captured clipboard payload must be dropped before database
/// ingestion according to high-confidence secret filtering and user-defined ignore regex rules.
pub fn should_skip_captured_payload(payload: &ClipboardPayload, cfg: &AppConfig) -> bool {
    let text = match payload {
        ClipboardPayload::Text { plain } | ClipboardPayload::RichText { plain, .. } => {
            plain.as_str()
        }
        ClipboardPayload::Image { .. } | ClipboardPayload::Files { .. } => return false,
    };
    if text.is_empty() {
        return false;
    }
    if cfg.portable.filter_sensitive_secrets && is_high_confidence_secret_text(text) {
        return true;
    }
    if !cfg.portable.ignore_regex_rules.is_empty()
        && matches_any_ignore_regex(text, &cfg.portable.ignore_regex_rules)
    {
        return true;
    }
    false
}

/// Returns `true` only when no native event-driven single-instance wakeup listener is active and
/// the host must fall back to polling `data_dir/wakeup.signal`.
pub const fn should_poll_wakeup_fallback(has_native_wakeup_listener: bool) -> bool {
    !has_native_wakeup_listener
}

pub fn ensure_runtime_dirs(paths: &AppPaths) -> Result<(), ClipboardXError> {
    if let Some(cfg_parent) = paths.config_path.parent() {
        std::fs::create_dir_all(cfg_parent).map_err(|err| {
            ClipboardXError::Storage(cbx_model::StorageError::blob_io(err.to_string()))
        })?;
    }
    for dir in [
        &paths.data_dir,
        &paths.blobs_dir,
        &paths.plugins_dir,
        &paths.logs_dir,
        &paths.updates_dir,
    ] {
        std::fs::create_dir_all(dir).map_err(|err| {
            ClipboardXError::Storage(cbx_model::StorageError::blob_io(err.to_string()))
        })?;
    }
    Ok(())
}

pub fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                total = total.saturating_add(dir_size(&entry.path()));
            }
        }
    }
    total
}

#[cfg(any(test, feature = "test-support"))]
static RELAUNCH_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Serializes unit tests that mutate process-global `PENDING_RELAUNCH_TARGET` so default
/// multi-threaded `cargo test` runs never race across `daemon::shared` and `daemon::launch`.
#[cfg(any(test, feature = "test-support"))]
pub fn relaunch_test_guard() -> std::sync::MutexGuard<'static, ()> {
    RELAUNCH_TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counterexample_relaunch_target_strips_cbx_prev_inode_and_preserves_explicit_swap_target() {
        let _guard = relaunch_test_guard();
        let _ = take_relaunch_request_on_exit();
        assert_eq!(take_relaunch_request_on_exit(), None);

        assert_eq!(
            strip_cbx_prev_backup_suffix(PathBuf::from("/opt/cbx/clipboardx.cbx-prev")),
            PathBuf::from("/opt/cbx/clipboardx")
        );
        assert_eq!(
            strip_cbx_prev_backup_suffix(PathBuf::from("C:\\ClipboardX\\ClipboardX.exe.cbx-prev")),
            PathBuf::from("C:\\ClipboardX\\ClipboardX.exe")
        );

        request_relaunch_on_exit(None);
        request_relaunch_on_exit(Some(PathBuf::from(
            "/home/user/Apps/ClipboardX.AppImage.cbx-prev",
        )));
        // Generic request must never clobber an explicit swapped update target.
        request_relaunch_on_exit(None);
        assert_eq!(
            take_relaunch_request_on_exit(),
            Some(Some(PathBuf::from("/home/user/Apps/ClipboardX.AppImage")))
        );
        assert_eq!(take_relaunch_request_on_exit(), None);
    }
}
