//! Pure-safe native drag-out payload codecs, temporary PNG export utilities, and active-drag guards.
//!
//! Provides UTF-16LE (`CF_UNICODETEXT`), Win32 `DROPFILES` (`CF_HDROP`), RFC 2483 `text/uri-list`,
//! HTTP URL detection, temp PNG export/cleanup, and a 30-second stale-proof active drag state guard
//! shared by Windows OLE, macOS `NSDraggingSession`, and Linux X11 XDND backends.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Byte size of the Win32 `DROPFILES` header (`pFiles: u32`, `pt: POINT`, `fNC: BOOL`, `fWide: BOOL`).
pub const DROPFILES_HEADER_BYTES: usize = 20;

/// Maximum duration (30 seconds) an OS-native drag-out flag may stay active before self-healing
/// in case an asynchronous drag end callback is dropped by the OS or compositor.
pub const NATIVE_DRAG_STALE_TIMEOUT_MS: u64 = 30_000;

static NATIVE_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static NATIVE_DRAG_STARTED_MS: AtomicU64 = AtomicU64::new(0);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Evaluates whether a drag timestamp has exceeded `timeout_ms` relative to `now_ms`.
pub const fn is_drag_timestamp_stale(started_ms: u64, now_ms: u64, timeout_ms: u64) -> bool {
    started_ms > 0 && now_ms.saturating_sub(started_ms) > timeout_ms
}

/// Marks an OS-native drag-out session as active and records its start timestamp.
pub fn mark_native_drag_started() {
    NATIVE_DRAG_STARTED_MS.store(now_epoch_ms(), Ordering::Release);
    NATIVE_DRAG_ACTIVE.store(true, Ordering::Release);
}

/// Marks the active OS-native drag-out session as finished and clears its timestamp.
pub fn mark_native_drag_finished() {
    NATIVE_DRAG_ACTIVE.store(false, Ordering::Release);
    NATIVE_DRAG_STARTED_MS.store(0, Ordering::Release);
}

/// RAII guard for synchronous OS-native drag-out loops (Windows OLE `DoDragDrop` and X11 XDND).
/// Automatically marks the drag finished on drop, even across early returns.
#[derive(Debug)]
pub struct ActiveNativeDragGuard {
    _private: (),
}

impl ActiveNativeDragGuard {
    /// Marks a native drag session active and returns a guard that clears it on drop.
    pub fn enter() -> Self {
        mark_native_drag_started();
        Self { _private: () }
    }
}

impl Drop for ActiveNativeDragGuard {
    fn drop(&mut self) {
        mark_native_drag_finished();
    }
}

/// Returns `true` while an OS-native drag-out session is in progress (including macOS async
/// `NSDraggingSession` lifecycles), automatically clearing stale flags older than 30 seconds.
pub fn is_native_drag_active() -> bool {
    if !NATIVE_DRAG_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let started = NATIVE_DRAG_STARTED_MS.load(Ordering::Acquire);
    let now = now_epoch_ms();
    if is_drag_timestamp_stale(started, now, NATIVE_DRAG_STALE_TIMEOUT_MS) {
        mark_native_drag_finished();
        return false;
    }
    true
}

/// Encodes UTF-8 text into a NUL-terminated UTF-16LE byte buffer suitable for `CF_UNICODETEXT`,
/// stripping embedded NUL code units so Win32/Chromium targets never truncate mid-string.
pub fn encode_unicode_text(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(2));
    for unit in text.encode_utf16().filter(|&u| u != 0) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// Encodes local file paths into a Win32 `CF_HDROP` payload (`DROPFILES` header with `fWide = 1`
/// followed by NUL-separated UTF-16LE paths and a terminating extra NUL code unit).
pub fn encode_drop_files(paths: &[PathBuf]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(DROPFILES_HEADER_BYTES + paths.len() * 64 + 4);
    // DROPFILES { pFiles: 20, pt: { x: 0, y: 0 }, fNC: 0, fWide: 1 }
    bytes.extend_from_slice(&(DROPFILES_HEADER_BYTES as u32).to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&0i32.to_le_bytes());
    bytes.extend_from_slice(&1i32.to_le_bytes());

    let mut wrote_any = false;
    for path in paths {
        let raw = path.as_os_str().to_string_lossy();
        if raw.is_empty() {
            continue;
        }
        for unit in raw.encode_utf16().filter(|&u| u != 0) {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        wrote_any = true;
    }

    if !wrote_any {
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// Returns the default temporary directory used when exporting image entries as PNG files for
/// native file drag-out to external applications.
pub fn temp_drag_dir() -> PathBuf {
    std::env::temp_dir().join("clipboardx-drag")
}

/// Sanitizes a file stem for temporary drag PNG exports, removing path separators and unsafe chars.
fn sanitize_drag_stem(raw_stem: &str) -> String {
    let cleaned: String = raw_stem
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(48)
        .collect();
    if cleaned.is_empty() {
        "clipboardx-image".to_owned()
    } else {
        cleaned
    }
}

/// Writes PNG bytes into a uniquely named file under `dir` so images can be dragged out as files.
pub fn write_temp_drag_png_in(
    dir: &Path,
    png_bytes: &[u8],
    file_stem: &str,
) -> io::Result<PathBuf> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

    std::fs::create_dir_all(dir)?;
    let stem = sanitize_drag_stem(file_stem);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let path = dir.join(format!("{stem}-{pid}-{ts_ms}-{seq}.png"));
    std::fs::write(&path, png_bytes)?;
    Ok(path)
}

/// Writes PNG bytes into the default ClipboardX drag temp directory for native file drag-out.
pub fn write_temp_drag_png(png_bytes: &[u8], file_stem: &str) -> io::Result<PathBuf> {
    write_temp_drag_png_in(&temp_drag_dir(), png_bytes, file_stem)
}

/// Removes stale `.png` drag-out temporary files inside `dir` whose modification age is at least
/// `max_age`. Safely ignores missing directories, subdirectories, non-PNG files, and locked files.
pub fn cleanup_temp_drag_dir_older_than(dir: &Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0usize;

    for entry in entries.flatten() {
        let path = entry.path();
        let is_png = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("png"));
        if !is_png || !path.is_file() {
            continue;
        }
        let age = entry
            .metadata()
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|mtime| now.duration_since(mtime).ok())
            .unwrap_or(Duration::ZERO);
        if age >= max_age && std::fs::remove_file(&path).is_ok() {
            removed = removed.saturating_add(1);
        }
    }

    removed
}

/// Removes stale temporary drag-out PNG files from [`temp_drag_dir`] older than `max_age`.
pub fn cleanup_stale_temp_drag_pngs(max_age: Duration) -> usize {
    cleanup_temp_drag_dir_older_than(&temp_drag_dir(), max_age)
}

/// Returns `true` when `text` (trimmed) is a single-line `http://` or `https://` URL without whitespace.
pub fn is_http_url(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
    {
        !rest.is_empty() && !rest.starts_with('/')
    } else {
        false
    }
}

/// Percent-encodes a single local path into an RFC 8089 `file://` URI suitable for `text/uri-list`.
fn encode_file_uri(path: &Path) -> Option<String> {
    let raw = path.as_os_str().to_string_lossy();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut uri = String::with_capacity(normalized.len() + 16);
    if normalized.starts_with('/') {
        uri.push_str("file://");
    } else {
        uri.push_str("file:///");
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in normalized.as_bytes() {
        let keep =
            b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':');
        if keep {
            uri.push(char::from(b));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[(b >> 4) as usize]));
            uri.push(char::from(HEX[(b & 0x0F) as usize]));
        }
    }
    Some(uri)
}

/// Encodes local file paths into an RFC 2483 `text/uri-list` payload (`\r\n`-terminated `file://` URIs)
/// used by Linux X11 XDND (`text/uri-list`) and cross-platform file drop targets.
pub fn encode_uri_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = String::new();
    for path in paths {
        if let Some(uri) = encode_file_uri(path) {
            out.push_str(&uri);
            out.push_str("\r\n");
        }
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_unicode_text_strips_embedded_nuls_and_terminates_utf16le() {
        let buf = encode_unicode_text("ab\0cd");
        let units: Vec<u16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| u16::from_le_bytes(c))
            .collect();
        assert_eq!(
            units,
            vec![b'a' as u16, b'b' as u16, b'c' as u16, b'd' as u16, 0]
        );
    }

    #[test]
    fn encode_drop_files_writes_wide_header_and_double_nul_terminator() {
        let paths = vec![PathBuf::from("C:\\a.txt"), PathBuf::from("C:\\b.png")];
        let buf = encode_drop_files(&paths);
        assert!(buf.len() > DROPFILES_HEADER_BYTES);
        assert_eq!(
            u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize,
            DROPFILES_HEADER_BYTES
        );
        // fWide == 1 at offset 16..20
        assert_eq!(i32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]), 1);
        // Ends with double UTF-16 NUL (4 zero bytes).
        assert_eq!(&buf[buf.len() - 4..], &[0, 0, 0, 0]);

        // Empty list still produces valid 20B header + double NUL.
        let empty = encode_drop_files(&[]);
        assert_eq!(empty.len(), DROPFILES_HEADER_BYTES + 4);
        assert_eq!(&empty[DROPFILES_HEADER_BYTES..], &[0, 0, 0, 0]);
    }

    #[test]
    fn encode_uri_list_percent_encodes_spaces_and_windows_separators() {
        let paths = vec![
            PathBuf::from("/tmp/my image.png"),
            PathBuf::from("C:\\Users\\Alice\\a b.txt"),
            PathBuf::from(""),
        ];
        let encoded = encode_uri_list(&paths);
        assert_eq!(
            String::from_utf8_lossy(&encoded),
            "file:///tmp/my%20image.png\r\nfile:///C:/Users/Alice/a%20b.txt\r\n"
        );
    }

    #[test]
    fn is_http_url_validates_single_line_http_and_https_only() {
        assert!(is_http_url("https://example.com/path?a=1"));
        assert!(is_http_url("  HTTP://localhost:8080  "));
        assert!(!is_http_url(""));
        assert!(!is_http_url("https://"));
        assert!(!is_http_url("https:///only-slash"));
        assert!(!is_http_url("ftp://example.com"));
        assert!(!is_http_url("https://a.com https://b.com"));
        assert!(!is_http_url("https://a.com\nline2"));
    }

    #[test]
    fn active_drag_guard_and_stale_timeout_behave_safely() {
        mark_native_drag_finished();
        assert!(!is_native_drag_active());

        {
            let _guard = ActiveNativeDragGuard::enter();
            assert!(is_native_drag_active());
        }
        assert!(!is_native_drag_active());

        // Stale timeout helper detects >30s stuck flags without sleeping.
        assert!(!is_drag_timestamp_stale(
            1_000,
            31_000,
            NATIVE_DRAG_STALE_TIMEOUT_MS
        ));
        assert!(is_drag_timestamp_stale(
            1_000,
            31_001,
            NATIVE_DRAG_STALE_TIMEOUT_MS
        ));
        assert!(!is_drag_timestamp_stale(
            0,
            999_999,
            NATIVE_DRAG_STALE_TIMEOUT_MS
        ));
    }

    #[test]
    fn write_and_cleanup_temp_drag_png_handles_sanitization_and_non_png_files() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "clipboardx-shared-drag-test-{}-{nanos}",
            std::process::id()
        ));

        let written = write_temp_drag_png_in(&dir, b"fake-png", "../bad/stem!");
        assert!(written.is_ok());
        if let Ok(path) = written {
            assert!(path.starts_with(&dir));
            assert!(path.is_file());
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            assert!(name.starts_with("badstem-"));
            assert!(name.ends_with(".png"));
        }

        let keep_txt = dir.join("keep.txt");
        let _ = std::fs::write(&keep_txt, b"keep");

        // `Duration::ZERO` removes all PNGs while preserving non-PNG files.
        let removed = cleanup_temp_drag_dir_older_than(&dir, Duration::ZERO);
        assert_eq!(removed, 1);
        assert!(keep_txt.is_file());

        let _ = std::fs::remove_dir_all(&dir);
        // Non-existent dir cleanup returns 0 gracefully.
        assert_eq!(cleanup_temp_drag_dir_older_than(&dir, Duration::ZERO), 0);
    }
}
