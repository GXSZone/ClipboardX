//! Zero-GUI shared runtime primitives reused verbatim by both `clipboardx-daemon` and `clipboardx`.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use cbx_engine::{AppPaths, is_high_confidence_secret_text, matches_any_ignore_regex};
use cbx_model::{AppConfig, ClipboardPayload, ClipboardXError};

static RELAUNCH_ON_EXIT: AtomicBool = AtomicBool::new(false);

/// Arms a clean process relaunch to execute after the main loop exits and both rolling-log and
/// single-instance handles have been dropped.
pub fn request_relaunch_on_exit() {
    RELAUNCH_ON_EXIT.store(true, Ordering::Release);
}

/// Atomically consumes the pending exit-relaunch flag.
pub fn take_relaunch_on_exit() -> bool {
    RELAUNCH_ON_EXIT.swap(false, Ordering::AcqRel)
}

type UiWakeupCallback = Arc<dyn Fn() + Send + Sync>;
pub(crate) type UiWakeupSlot = Arc<Mutex<Option<UiWakeupCallback>>>;

pub(crate) fn trigger_ui_wakeup(slot: &UiWakeupSlot) {
    let cb = slot.lock().ok().and_then(|g| g.clone());
    if let Some(cb) = cb {
        cb();
    }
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

pub(crate) fn ensure_runtime_dirs(paths: &AppPaths) -> Result<(), ClipboardXError> {
    if let Some(cfg_parent) = paths.config_path.parent() {
        std::fs::create_dir_all(cfg_parent).map_err(|err| {
            ClipboardXError::Storage(cbx_model::StorageError::BlobIo(err.to_string()))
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
            ClipboardXError::Storage(cbx_model::StorageError::BlobIo(err.to_string()))
        })?;
    }
    Ok(())
}

pub(crate) fn dir_size(dir: &Path) -> u64 {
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
