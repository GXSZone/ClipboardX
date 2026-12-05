//! Pure-Rust helpers for macOS drag-out URL classification, temporary PNG staging,
//! and asynchronous `NSDraggingSession` active-state tracking.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DRAG_STALE_TIMEOUT_MS: u64 = 30_000;
const STAGED_IMAGE_RETENTION: Duration = Duration::from_secs(300);

static ACTIVE_DRAG_STARTED_MS: AtomicU64 = AtomicU64::new(0);
static STAGED_FILE_SEQ: AtomicU64 = AtomicU64::new(1);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(1)
        .max(1)
}

/// Returns `true` when `text` is a single-line `http://` or `https://` URL.
pub fn is_http_url(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    (lower.starts_with("https://") && trimmed.len() > "https://".len())
        || (lower.starts_with("http://") && trimmed.len() > "http://".len())
}

/// Sanitizes a suggested drag filename to a safe single-segment `.png` basename.
pub fn sanitize_drag_png_name(raw: &str) -> String {
    let leaf = raw.trim().rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = leaf
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(64)
        .collect();
    let stem = cleaned
        .trim_matches('.')
        .strip_suffix(".png")
        .or_else(|| cleaned.trim_matches('.').strip_suffix(".PNG"))
        .unwrap_or_else(|| cleaned.trim_matches('.'));
    if stem.is_empty() {
        "clipboard-image.png".to_owned()
    } else {
        format!("{stem}.png")
    }
}

fn cleanup_stale_drag_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let now = SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
            && now
                .duration_since(modified)
                .is_ok_and(|age| age > STAGED_IMAGE_RETENTION)
        {
            let _ = fs::remove_file(path);
        }
    }
}

/// Writes `png_bytes` to a private temporary file so macOS drop targets (Finder, browsers,
/// messaging apps) can receive a standard `NSURL` file drop with a native Finder icon.
pub fn stage_image_png_for_drag(png_bytes: &[u8], suggested_file_name: &str) -> Option<PathBuf> {
    if png_bytes.is_empty() {
        return None;
    }
    let dir = std::env::temp_dir().join("clipboardx-drag-export");
    fs::create_dir_all(&dir).ok()?;
    cleanup_stale_drag_files(&dir);

    let seq = STAGED_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let safe_name = sanitize_drag_png_name(suggested_file_name);
    let path = dir.join(format!("{}-{seq}-{safe_name}", std::process::id()));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path).ok()?;
    if file.write_all(png_bytes).is_err() {
        drop(file);
        let _ = fs::remove_file(&path);
        return None;
    }
    Some(path)
}

/// RAII guard marking an OS-native drag session active until dropped or explicitly transferred
/// to an asynchronous AppKit completion callback.
pub struct ActiveNativeDragGuard;

impl ActiveNativeDragGuard {
    pub fn enter() -> Self {
        ACTIVE_DRAG_STARTED_MS.store(now_epoch_ms(), Ordering::Release);
        Self
    }
}

impl Drop for ActiveNativeDragGuard {
    fn drop(&mut self) {
        mark_native_drag_finished();
    }
}

/// Clears the active native drag indicator once AppKit reports session completion.
pub fn mark_native_drag_finished() {
    ACTIVE_DRAG_STARTED_MS.store(0, Ordering::Release);
}

/// Returns `true` while an AppKit drag session is still in flight (with a 30s stale safeguard).
pub fn is_native_drag_active() -> bool {
    let started = ACTIVE_DRAG_STARTED_MS.load(Ordering::Acquire);
    if started == 0 {
        return false;
    }
    if now_epoch_ms().saturating_sub(started) > DRAG_STALE_TIMEOUT_MS {
        ACTIVE_DRAG_STARTED_MS.store(0, Ordering::Release);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_http_urls_and_sanitizes_drag_image_names() {
        assert!(is_http_url("https://example.com/a/b"));
        assert!(is_http_url("http://localhost:8080"));
        assert!(!is_http_url("https://"));
        assert!(!is_http_url("hello world"));

        assert_eq!(sanitize_drag_png_name("../secret/img.png"), "img.png");
        assert_eq!(sanitize_drag_png_name("screenshot"), "screenshot.png");
        assert_eq!(sanitize_drag_png_name("///..."), "clipboard-image.png");
    }

    #[test]
    fn stages_png_bytes_and_tracks_active_drag_guard() {
        let guard = ActiveNativeDragGuard::enter();
        assert!(is_native_drag_active());
        drop(guard);
        assert!(!is_native_drag_active());

        let staged = stage_image_png_for_drag(b"\x89PNGtest", "clip.png");
        assert!(staged.is_some());
        if let Some(path) = staged {
            assert!(path.is_file());
            let _ = fs::remove_file(path);
        }
    }
}
