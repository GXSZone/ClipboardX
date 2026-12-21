//! Pure-safe platform contract for cross-application OS-native drag-out (`CF_UNICODETEXT`,
//! `CF_HDROP`, Cocoa `NSDraggingSession`, X11 XDND `text/uri-list`), temporary PNG staging,
//! and self-healing active-drag state guards.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Payload transferred from ClipboardX to an external desktop application via native drag-and-drop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeDragData {
    Text(String),
    Files(Vec<PathBuf>),
}

/// Visual specification for the floating `28×28` rounded type badge that follows the cursor
/// during cross-window native drag-out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeDragBadgeVisual {
    pub label: String,
    pub bg_rgb: u32,
    pub fg_rgb: u32,
}

impl NativeDragBadgeVisual {
    pub fn new(label: impl Into<String>, bg_rgb: u32, fg_rgb: u32) -> Self {
        Self {
            label: label.into(),
            bg_rgb,
            fg_rgb,
        }
    }
}

/// Pixel width and height of the floating native drag badge bitmap (`28 × 28`).
pub const DRAG_BADGE_BITMAP_DIM: usize = 28;
const DRAG_BADGE_CORNER_RADIUS: f32 = 7.0;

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

    /// Initiates native OS drag-out with an optional floating `28×28` rounded type badge attached
    /// to the cursor (`IDragSourceHelper` on Windows, `NSDraggingItem` on macOS, X11 drag icon).
    fn start_native_drag_with_badge(
        &self,
        data: &NativeDragData,
        _badge: Option<&NativeDragBadgeVisual>,
    ) -> NativeDragOutcome {
        self.start_native_drag(data)
    }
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

/// Returns the current effective user id on Linux via `/proc/self` (owned by the process's
/// effective uid). Returns `None` on platforms without `/proc`.
#[cfg(target_os = "linux")]
fn current_effective_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self").ok().map(|meta| meta.uid())
}

/// Returns a private per-user directory for temporary drag-out PNG files. On Linux this prefers
/// `$XDG_RUNTIME_DIR` (already mode 0700 per user) and otherwise falls back to a uid-suffixed
/// directory under the system temp dir; on other Unix platforms the per-user `$TMPDIR` is used.
pub fn temp_drag_dir() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        let uid_suffix = current_effective_uid()
            .map(|uid| format!("-{uid}"))
            .unwrap_or_default();
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
            && !runtime.is_empty()
        {
            return PathBuf::from(runtime).join(format!("clipboardx-drag{uid_suffix}"));
        }
        return std::env::temp_dir().join(format!("clipboardx-drag{uid_suffix}"));
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        std::env::temp_dir().join("clipboardx-drag")
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("clipboardx-drag")
    }
}

/// Ensures `dir` exists as a real directory (never a symlink) with mode 0700 owned by the
/// current user. Returns the directory metadata after verification.
#[cfg(unix)]
fn ensure_private_drag_dir(dir: &Path) -> io::Result<std::fs::Metadata> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    std::fs::create_dir_all(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "drag temp path exists but is not a real directory (symlink or file rejected)",
        ));
    }
    if meta.mode() & 0o777 != 0o700 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        let refreshed = std::fs::symlink_metadata(dir)?;
        if refreshed.mode() & 0o777 != 0o700 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "drag temp directory could not be restricted to mode 0700",
            ));
        }
        return Ok(refreshed);
    }
    Ok(meta)
}

#[cfg(not(unix))]
fn ensure_private_drag_dir(dir: &Path) -> io::Result<std::fs::Metadata> {
    std::fs::create_dir_all(dir)?;
    std::fs::symlink_metadata(dir)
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

    let dir_meta = ensure_private_drag_dir(dir)?;
    let stem = sanitize_drag_stem(file_stem);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let path = dir.join(format!("{stem}-{pid}-{ts_ms}-{seq}.png"));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // The freshly created file is owned by our effective uid; the directory must have the
        // same owner or it was pre-planted by another user.
        let file_uid = file.metadata()?.uid();
        if dir_meta.uid() != file_uid {
            drop(file);
            let _ = std::fs::remove_file(&path);
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "drag temp directory is not owned by the current user",
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = &dir_meta;
    if let Err(err) = std::io::Write::write_all(&mut file, png_bytes) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(err);
    }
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
    crate::clipboard::encode_local_path_to_file_uri(&raw)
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

const fn drag_badge_glyph_5x7(ch: char) -> [u8; 7] {
    match ch {
        'A' => [
            0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'B' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110,
        ],
        'C' => [
            0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110,
        ],
        'D' => [
            0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110,
        ],
        'E' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111,
        ],
        'F' => [
            0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'G' => [
            0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01110,
        ],
        'H' => [
            0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001,
        ],
        'I' => [
            0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        'J' => [
            0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100,
        ],
        'K' => [
            0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001,
        ],
        'L' => [
            0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111,
        ],
        'M' => [
            0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001,
        ],
        'N' => [
            0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001,
        ],
        'O' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'P' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000,
        ],
        'Q' => [
            0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101,
        ],
        'R' => [
            0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001,
        ],
        'S' => [
            0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        'T' => [
            0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'U' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        'V' => [
            0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100,
        ],
        'W' => [
            0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001,
        ],
        'X' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001,
        ],
        'Y' => [
            0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100,
        ],
        'Z' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111,
        ],
        '0' => [
            0b01110, 0b10011, 0b10101, 0b10101, 0b11001, 0b10001, 0b01110,
        ],
        '1' => [
            0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110,
        ],
        '2' => [
            0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111,
        ],
        '3' => [
            0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110,
        ],
        '4' => [
            0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010,
        ],
        '5' => [
            0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110,
        ],
        '6' => [
            0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110,
        ],
        '7' => [
            0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000,
        ],
        '8' => [
            0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110,
        ],
        '9' => [
            0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00001, 0b01110,
        ],
        '#' => [
            0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000,
        ],
        _ => [
            0b00000, 0b00100, 0b01110, 0b00100, 0b00000, 0b00100, 0b00000,
        ],
    }
}

fn rasterize_drag_badge_pixels(badge: &NativeDragBadgeVisual, bgra_order: bool) -> Vec<u8> {
    let dim = DRAG_BADGE_BITMAP_DIM;
    let mut buf = vec![0u8; dim * dim * 4];
    let bg_r = ((badge.bg_rgb >> 16) & 0xFF) as u8;
    let bg_g = ((badge.bg_rgb >> 8) & 0xFF) as u8;
    let bg_b = (badge.bg_rgb & 0xFF) as u8;

    let fg_r = ((badge.fg_rgb >> 16) & 0xFF) as u8;
    let fg_g = ((badge.fg_rgb >> 8) & 0xFF) as u8;
    let fg_b = (badge.fg_rgb & 0xFF) as u8;

    let half_ext = (dim as f32) * 0.5 - 1.0;
    let center = (dim as f32) * 0.5;
    let inner = (half_ext - DRAG_BADGE_CORNER_RADIUS).max(0.0);

    for py in 0..dim {
        for px in 0..dim {
            let dx = ((px as f32 + 0.5) - center).abs() - inner;
            let dy = ((py as f32 + 0.5) - center).abs() - inner;
            let ox = dx.max(0.0);
            let oy = dy.max(0.0);
            let dist = (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) - DRAG_BADGE_CORNER_RADIUS;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov > 0.0 {
                let a = (cov * 246.0).round() as u8;
                let af = f32::from(a) / 255.0;
                let pr = (f32::from(bg_r) * af).round() as u8;
                let pg = (f32::from(bg_g) * af).round() as u8;
                let pb = (f32::from(bg_b) * af).round() as u8;
                let off = (py * dim + px) * 4;
                if bgra_order {
                    buf[off] = pb;
                    buf[off + 1] = pg;
                    buf[off + 2] = pr;
                } else {
                    buf[off] = pr;
                    buf[off + 1] = pg;
                    buf[off + 2] = pb;
                }
                buf[off + 3] = a;
            }
        }
    }

    let chars: Vec<char> = badge
        .label
        .trim()
        .chars()
        .filter(|c| c.is_ascii_graphic())
        .map(|c| c.to_ascii_uppercase())
        .take(3)
        .collect();
    if !chars.is_empty() {
        let glyph_w = 5usize;
        let glyph_h = 7usize;
        let gap = 1usize;
        let total_w = chars.len() * glyph_w + chars.len().saturating_sub(1) * gap;
        let start_x = dim.saturating_sub(total_w) / 2;
        let start_y = dim.saturating_sub(glyph_h) / 2;

        for (ci, ch) in chars.into_iter().enumerate() {
            let rows = drag_badge_glyph_5x7(ch);
            let gx0 = start_x + ci * (glyph_w + gap);
            for (gy, row_bits) in rows.into_iter().enumerate() {
                for gx in 0..glyph_w {
                    if (row_bits >> (4 - gx)) & 1 != 0 {
                        let x = gx0 + gx;
                        let y = start_y + gy;
                        if x < dim && y < dim {
                            let off = (y * dim + x) * 4;
                            if bgra_order {
                                buf[off] = fg_b;
                                buf[off + 1] = fg_g;
                                buf[off + 2] = fg_r;
                            } else {
                                buf[off] = fg_r;
                                buf[off + 1] = fg_g;
                                buf[off + 2] = fg_b;
                            }
                            buf[off + 3] = 255;
                        }
                    }
                }
            }
        }
    }

    buf
}

/// Renders a `28×28` top-down premultiplied 32-bit BGRA rounded badge bitmap (Windows DIB format).
pub fn rasterize_drag_badge_bgra(badge: &NativeDragBadgeVisual) -> Vec<u8> {
    rasterize_drag_badge_pixels(badge, true)
}

/// Renders a `28×28` top-down premultiplied 32-bit RGBA rounded badge bitmap (macOS / Linux format).
pub fn rasterize_drag_badge_rgba(badge: &NativeDragBadgeVisual) -> Vec<u8> {
    rasterize_drag_badge_pixels(badge, false)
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

        let uri = encode_uri_list(&[
            PathBuf::from("/tmp/my image.png"),
            PathBuf::from(r"/tmp/a\b.png"),
        ]);
        assert_eq!(
            String::from_utf8_lossy(&uri),
            "file:///tmp/my%20image.png\r\nfile:///tmp/a%5Cb.png\r\n"
        );

        assert!(is_http_url("https://example.com/a"));
        assert!(!is_http_url("javascript:alert(1)"));

        mark_native_drag_finished();
        {
            let _g = ActiveNativeDragGuard::enter();
            assert!(is_native_drag_active());
        }
        assert!(!is_native_drag_active());

        let badge = NativeDragBadgeVisual::new("RS", 0xF1EAFF, 0x6D28D9);
        let bgra = rasterize_drag_badge_bgra(&badge);
        let rgba = rasterize_drag_badge_rgba(&badge);
        assert_eq!(
            bgra.len(),
            DRAG_BADGE_BITMAP_DIM * DRAG_BADGE_BITMAP_DIM * 4
        );
        assert_eq!(rgba.len(), bgra.len());
        assert_eq!(bgra[3], 0);
        assert_eq!(rgba[3], 0);
        let center_off =
            (DRAG_BADGE_BITMAP_DIM / 2 * DRAG_BADGE_BITMAP_DIM + DRAG_BADGE_BITMAP_DIM / 2) * 4;
        assert!(bgra[center_off + 3] >= 240);
        assert_eq!(bgra[center_off], rgba[center_off + 2]);
    }
    #[cfg(unix)]
    #[test]
    fn counterexample_drag_temp_dir_is_private_owned_and_rejects_symlink() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root =
            std::env::temp_dir().join(format!("cbx-drag-hardening-{}-{nanos}", std::process::id()));
        assert!(std::fs::create_dir_all(&root).is_ok());
        let dir = root.join("private");
        // Pre-create a world-readable directory; write must tighten it to 0700.
        assert!(std::fs::create_dir_all(&dir).is_ok());
        assert!(std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).is_ok());
        let png = b"\x89PNG\r\n\x1a\npayload";
        let path = write_temp_drag_png_in(&dir, png, "clip-1");
        let path = match path {
            Ok(p) => p,
            Err(err) => panic!("writing into a valid private dir must succeed: {err}"),
        };
        let dir_meta = std::fs::symlink_metadata(&dir).ok();
        assert_eq!(
            dir_meta.as_ref().map(|m| m.mode() & 0o777),
            Some(0o700),
            "drag temp directory must be tightened to 0700"
        );
        assert_eq!(
            std::fs::symlink_metadata(&path)
                .ok()
                .map(|m| m.mode() & 0o777),
            Some(0o600),
            "drag temp PNG must be created with mode 0600"
        );
        assert_eq!(std::fs::read(&path).ok().as_deref(), Some(&png[..]));

        // A symlink at the drag directory path must be rejected, never followed for writes.
        let victim = root.join("victim-dir");
        assert!(std::fs::create_dir_all(&victim).is_ok());
        let link = root.join("link-dir");
        let linked = std::os::unix::fs::symlink(&victim, &link);
        assert!(linked.is_ok());
        let res = write_temp_drag_png_in(&link, png, "clip-2");
        assert!(
            res.is_err(),
            "symlinked drag temp directory must be rejected instead of followed"
        );
        assert_eq!(
            std::fs::read_dir(&victim).map(|d| d.count()).unwrap_or(99),
            0,
            "nothing may be written through a symlinked drag directory"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
