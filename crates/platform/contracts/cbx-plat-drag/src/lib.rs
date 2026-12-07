#![forbid(unsafe_code)]

//! Pure-safe platform contract for cross-application OS-native drag-out (`CF_UNICODETEXT`,
//! `CF_HDROP`, Cocoa `NSDraggingSession`, X11 XDND `text/uri-list`), temporary PNG staging,
//! and self-healing active-drag state guards.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cbx_model as _;

/// Payload transferred from ClipboardX to an external desktop application via native drag-and-drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDragData {
    Text(String),
    Files(Vec<PathBuf>),
}

/// Terminal outcome of a native OS drag-and-drop operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeDragOutcome {
    Dropped,
    Cancelled,
    Unsupported,
}

/// Cross-application OS-native drag-out backend contract.
pub trait DragBackend: Send + Sync {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome;
}

/// Byte size of the Win32 `DROPFILES` header (`pFiles: u32`, `pt: POINT`, `fNC: BOOL`, `fWide: BOOL`).
pub const DROPFILES_HEADER_BYTES: usize = 20;

/// Maximum duration (30 seconds) an OS-native drag-out flag may stay active before self-healing.
pub const NATIVE_DRAG_STALE_TIMEOUT_MS: u64 = 30_000;

static NATIVE_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static NATIVE_DRAG_STARTED_MS: AtomicU64 = AtomicU64::new(0);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

pub const fn is_drag_timestamp_stale(started_ms: u64, now_ms: u64, timeout_ms: u64) -> bool {
    started_ms > 0 && now_ms.saturating_sub(started_ms) > timeout_ms
}

pub fn mark_native_drag_started() {
    NATIVE_DRAG_STARTED_MS.store(now_epoch_ms(), Ordering::Release);
    NATIVE_DRAG_ACTIVE.store(true, Ordering::Release);
}

pub fn mark_native_drag_finished() {
    NATIVE_DRAG_ACTIVE.store(false, Ordering::Release);
    NATIVE_DRAG_STARTED_MS.store(0, Ordering::Release);
}

/// RAII guard for synchronous OS-native drag-out loops (Windows OLE `DoDragDrop` and X11 XDND).
#[derive(Debug)]
pub struct ActiveNativeDragGuard {
    _private: (),
}

impl ActiveNativeDragGuard {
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

/// Encodes UTF-8 text into a NUL-terminated UTF-16LE byte buffer suitable for `CF_UNICODETEXT`.
pub fn encode_unicode_text(text: &str) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(2));
    for unit in text.encode_utf16().filter(|&u| u != 0) {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// Encodes local file paths into a Win32 `CF_HDROP` payload (`DROPFILES` header with `fWide = 1`).
pub fn encode_drop_files(paths: &[PathBuf]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(DROPFILES_HEADER_BYTES + paths.len() * 64 + 4);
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

pub fn temp_drag_dir() -> PathBuf {
    std::env::temp_dir().join("clipboardx-drag")
}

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

pub fn write_temp_drag_png(png_bytes: &[u8], file_stem: &str) -> io::Result<PathBuf> {
    write_temp_drag_png_in(&temp_drag_dir(), png_bytes, file_stem)
}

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

pub fn cleanup_stale_temp_drag_pngs(max_age: Duration) -> usize {
    cleanup_temp_drag_dir_older_than(&temp_drag_dir(), max_age)
}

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

/// Encodes local file paths into an RFC 2483 `text/uri-list` payload (`\r\n`-terminated `file://` URIs).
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
    fn codecs_and_active_drag_guard_roundtrip_cleanly() {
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

        let drop_buf = encode_drop_files(&[PathBuf::from("C:\\a.txt")]);
        assert_eq!(
            i32::from_le_bytes([drop_buf[16], drop_buf[17], drop_buf[18], drop_buf[19]]),
            1
        );
        assert_eq!(&drop_buf[drop_buf.len() - 4..], &[0, 0, 0, 0]);

        let uri = encode_uri_list(&[PathBuf::from("/tmp/my image.png")]);
        assert_eq!(
            String::from_utf8_lossy(&uri),
            "file:///tmp/my%20image.png\r\n"
        );

        assert!(is_http_url("https://example.com/a"));
        assert!(!is_http_url("javascript:alert(1)"));

        mark_native_drag_finished();
        {
            let _g = ActiveNativeDragGuard::enter();
            assert!(is_native_drag_active());
        }
        assert!(!is_native_drag_active());
    }
}
