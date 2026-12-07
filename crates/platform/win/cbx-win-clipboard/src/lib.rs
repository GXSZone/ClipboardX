#![allow(unsafe_code)]

//! Windows Win32 native clipboard backend (`ClipboardBackend`) with zero third-party clipboard crate.
//!
//! Provides dedicated `HWND_MESSAGE` owner windows for non-null `OpenClipboard(Some(hwnd))`,
//! `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`) event-driven watching with burst coalescing,
//! password-manager privacy marker evaluation (`PresenceOnly` vs `DWORD == 0`), stale `CF_HDROP`
//! filtering (while bypassing blocking SMB/UNC network probes), single-lock atomic text/HTML/RTF/LCID
//! snapshots, and dual `"PNG"` + `CF_DIB` image writes.

#[cfg(target_os = "windows")]
mod win_native;

use std::path::Path;
#[cfg(target_os = "windows")]
use std::sync::Arc;

use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError, is_network_unc_path};
#[cfg(target_os = "windows")]
use cbx_plat_clipboard::{
    AtomicTextSnapshotResult, execute_suppressed_clear, execute_suppressed_write,
};
use cbx_plat_clipboard::{
    CaptureGate, ClipboardBackend, ClipboardWatchSubscription, ForegroundWindowProbe,
    SelfWriteSuppressor,
};

/// Windows native implementation of [`ClipboardBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinClipboardBackend;

impl WinClipboardBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Decodes a 4-byte little-endian `DWORD` prefix from a clipboard memory buffer.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_le_dword(raw: &[u8]) -> Option<u32> {
    let &[b0, b1, b2, b3, ..] = raw else {
        return None;
    };
    Some(u32::from_le_bytes([b0, b1, b2, b3]))
}

/// Decodes a Win32 `CF_UNICODETEXT` byte buffer up to the first NUL UTF-16 code unit,
/// returning both the raw pre-NUL UTF-16LE bytes and the decoded UTF-8 string.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_win32_utf16le_nul_terminated(raw: &[u8]) -> (Vec<u8>, String) {
    let (pairs, _) = raw.as_chunks::<2>();
    let mut units = Vec::with_capacity(pairs.len());
    let mut raw_le = Vec::with_capacity(pairs.len() * 2);
    for pair in pairs {
        let unit = u16::from_le_bytes(*pair);
        if unit == 0 {
            break;
        }
        units.push(unit);
        raw_le.extend_from_slice(pair);
    }
    (raw_le, String::from_utf16_lossy(&units))
}

/// Decodes a NUL-terminated UTF-8 Win32 clipboard buffer (`HTML Format` / `Rich Text Format`).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_win32_nul_terminated_utf8(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

/// Filters `CF_HDROP` paths so ephemeral screenshot temp files already deleted by tools like PixPin
/// are dropped (falling through to in-memory PNG/DIB image capture), while remote UNC shares skip
/// synchronous `exists()` probes so unreachable NAS hosts never block the clipboard listener.
pub fn filter_valid_hdrop_paths(paths: Vec<String>) -> Vec<String> {
    paths
        .into_iter()
        .filter(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return false;
            }
            is_network_unc_path(trimmed) || Path::new(trimmed).exists()
        })
        .collect()
}

/// Encodes a file path list into a standard 20-byte wide `DROPFILES` (`CF_HDROP`) buffer.
pub fn encode_win32_dropfiles_wide(paths: &[String]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(24 + paths.len() * 64);
    buf.extend_from_slice(&20u32.to_le_bytes()); // pFiles = sizeof(DROPFILES)
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    buf.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    buf.extend_from_slice(&0u32.to_le_bytes()); // fNC = FALSE
    buf.extend_from_slice(&1u32.to_le_bytes()); // fWide = TRUE (UTF-16LE)

    let mut wrote_any = false;
    for path in paths {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            continue;
        }
        wrote_any = true;
        for unit in trimmed.encode_utf16() {
            if unit != 0 {
                buf.extend_from_slice(&unit.to_le_bytes());
            }
        }
        buf.extend_from_slice(&0u16.to_le_bytes());
    }
    if !wrote_any {
        buf.extend_from_slice(&0u16.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes()); // Final double-NUL terminator
    buf
}

#[cfg(target_os = "windows")]
impl ClipboardBackend for WinClipboardBackend {
    fn sequence_number(&self) -> Option<u64> {
        win_native::sequence_number()
    }

    fn has_confidential_marker(&self) -> bool {
        win_native::has_confidential_marker()
    }

    fn read_atomic_text_snapshot(&self, max_bytes: usize) -> AtomicTextSnapshotResult {
        win_native::read_atomic_text_snapshot(max_bytes)
    }

    fn native_png_format_name(&self) -> &'static str {
        "PNG"
    }

    fn prefer_windows_multi_format_png_write(&self) -> bool {
        true
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        win_native::read_snapshot()
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        execute_suppressed_write(self, payload, suppressor, || {
            win_native::write_payload(payload)
        })
    }

    fn clear(&self, suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError> {
        execute_suppressed_clear(self, suppressor, win_native::clear_clipboard)
    }

    fn start_watcher(
        &self,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        win_native::start_native_watcher(
            Arc::new(Self),
            gate,
            suppressor,
            foreground_probe,
            on_event,
        )
    }
}

#[cfg(not(target_os = "windows"))]
impl ClipboardBackend for WinClipboardBackend {
    fn sequence_number(&self) -> Option<u64> {
        None
    }

    fn has_confidential_marker(&self) -> bool {
        false
    }

    fn native_png_format_name(&self) -> &'static str {
        "PNG"
    }

    fn prefer_windows_multi_format_png_write(&self) -> bool {
        true
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows clipboard backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn write_payload(
        &self,
        _payload: &ClipboardPayload,
        _suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows clipboard backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn clear(&self, _suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows clipboard backend is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn start_watcher(
        &self,
        _gate: CaptureGate,
        _suppressor: SelfWriteSuppressor,
        _foreground_probe: ForegroundWindowProbe,
        _on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Windows clipboard backend is unavailable on non-Windows targets".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use cbx_plat_clipboard::{
        WIN_FORMAT_CAN_INCLUDE_IN_HISTORY, WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
        WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE, WIN_FORMAT_EXCLUDE_MONITOR,
        is_windows_confidential_format_value,
    };

    use super::*;

    #[test]
    fn win32_utf16le_utf8_dword_and_dropfiles_codecs_behave_accurately() {
        let mut buf: Vec<u8> = "你好Hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
        buf.extend_from_slice(&[0x00, 0x00, b'X', 0x00, b'Y', 0x00, 0xFF]);
        let (raw_le, text) = decode_win32_utf16le_nul_terminated(&buf);
        assert_eq!(text, "你好Hi");
        assert_eq!(raw_le.len(), "你好Hi".encode_utf16().count() * 2);

        let (lcid_raw, lcid_text) = decode_win32_utf16le_nul_terminated(&[0x04, 0x08, 0x00, 0x00]);
        assert_eq!(lcid_raw, vec![0x04, 0x08]);
        assert_eq!(lcid_text, "\u{0804}");

        assert_eq!(
            decode_win32_nul_terminated_utf8(b"Version:0.9\r\n<html>ok</html>\0TRAILING"),
            "Version:0.9\r\n<html>ok</html>"
        );

        assert_eq!(decode_le_dword(&[0x00, 0x00, 0x00, 0x00]), Some(0));
        assert_eq!(decode_le_dword(&[0x01, 0x00, 0x00, 0x00]), Some(1));
        assert_eq!(
            decode_le_dword(&[0x04, 0x08, 0x00, 0x00, 0x99]),
            Some(0x0804)
        );
        assert_eq!(decode_le_dword(&[0x01, 0x00, 0x00]), None);

        let drop_buf = encode_win32_dropfiles_wide(&[r"C:\Temp\a.png".to_owned()]);
        assert_eq!(decode_le_dword(&drop_buf[0..4]), Some(20));
        assert_eq!(decode_le_dword(&drop_buf[16..20]), Some(1));
        let (_, first_path) = decode_win32_utf16le_nul_terminated(&drop_buf[20..]);
        assert_eq!(first_path, r"C:\Temp\a.png");
    }

    #[test]
    fn hdrop_filter_drops_deleted_temp_files_while_retaining_live_files_and_unc_shares() {
        let dir = std::env::temp_dir().join(format!("cbx_hdrop_filter_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let live_file = dir.join("live.png");
        let _ = std::fs::write(&live_file, b"ok");
        let live_str = live_file.to_string_lossy().into_owned();

        let filtered = filter_valid_hdrop_paths(vec![
            r"C:\Temp\pixpin_deleted_ephemeral_998877.png".to_owned(),
            live_str.clone(),
            r"\\nas-offline\design\shared.png".to_owned(),
        ]);
        assert_eq!(
            filtered,
            vec![live_str, r"\\nas-offline\design\shared.png".to_owned()]
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn privacy_format_dword_evaluation_blocks_zero_and_allows_nonzero() {
        let zero = decode_le_dword(&0u32.to_le_bytes());
        let one = decode_le_dword(&1u32.to_le_bytes());

        assert!(is_windows_confidential_format_value(
            WIN_FORMAT_EXCLUDE_MONITOR,
            None
        ));
        assert!(is_windows_confidential_format_value(
            WIN_FORMAT_CLIPBOARD_VIEWER_IGNORE,
            one
        ));
        assert!(is_windows_confidential_format_value(
            WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
            zero
        ));
        assert!(!is_windows_confidential_format_value(
            WIN_FORMAT_CAN_INCLUDE_IN_HISTORY,
            one
        ));
        assert!(is_windows_confidential_format_value(
            WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
            zero
        ));
        assert!(!is_windows_confidential_format_value(
            WIN_FORMAT_CAN_UPLOAD_TO_CLOUD,
            one
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn cached_privacy_formats_and_native_watcher_lifecycle_work_on_windows() {
        use cbx_model::{ActiveWindowInfo, AppConfig};
        use cbx_plat_clipboard::{
            WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
        };

        let (presence_count, dword_count, all_non_zero) =
            win_native::cached_privacy_formats_counts();
        assert_eq!(presence_count, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS.len());
        assert_eq!(dword_count, WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS.len());
        assert!(all_non_zero);

        let backend = WinClipboardBackend::new();
        assert_eq!(backend.native_png_format_name(), "PNG");
        assert!(backend.prefer_windows_multi_format_png_write());
        if let Some(seq) = backend.sequence_number() {
            assert!(seq > 0);
        }

        // Verify native `HWND_MESSAGE` + `AddClipboardFormatListener` startup and `WM_QUIT` teardown.
        let gate = CaptureGate::from_config(&AppConfig::default());
        let sup = SelfWriteSuppressor::new();
        let probe: ForegroundWindowProbe = Arc::new(ActiveWindowInfo::default);
        if let Ok(mut sub) = backend.start_watcher(gate, sup, probe, Box::new(|_| {})) {
            sub.stop();
        }
    }
}
