#![allow(unsafe_code)]

//! Windows Win32 clipboard backend providing lock-free sequence tracking, password-manager
//! privacy marker evaluation (`PresenceOnly` vs `DWORD == 0`), single-lock atomic text/HTML/RTF/LCID
//! snapshots, and multi-format PNG clipboard writes.

#[cfg(target_os = "windows")]
use std::sync::Arc;

use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError};
use cbx_plat_clipboard::{
    AtomicTextSnapshotResult, CaptureGate, ClipboardBackend, ClipboardWatchSubscription,
    ForegroundWindowProbe, SelfWriteSuppressor,
};
#[cfg(target_os = "windows")]
use cbx_plat_clipboard::{
    shared_clear_clipboard, shared_read_payload_snapshot, shared_write_clipboard_payload,
    start_standard_clipboard_watcher,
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
fn decode_le_dword(raw: &[u8]) -> Option<u32> {
    let &[b0, b1, b2, b3, ..] = raw else {
        return None;
    };
    Some(u32::from_le_bytes([b0, b1, b2, b3]))
}

/// Decodes a Win32 `CF_UNICODETEXT` byte buffer up to the first NUL UTF-16 code unit,
/// returning both the raw pre-NUL UTF-16LE bytes and the decoded UTF-8 string.
#[cfg(any(target_os = "windows", test))]
fn decode_win32_utf16le_nul_terminated(raw: &[u8]) -> (Vec<u8>, String) {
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
fn decode_win32_nul_terminated_utf8(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

#[cfg(target_os = "windows")]
mod win_impl {
    use std::sync::OnceLock;

    use cbx_plat_clipboard::{
        AtomicClipboardTextSnapshot, AtomicTextSnapshotResult,
        WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
        is_windows_confidential_format_value,
    };
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW,
    };
    use windows::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows::core::PCWSTR;

    use super::{
        decode_le_dword, decode_win32_nul_terminated_utf8, decode_win32_utf16le_nul_terminated,
    };

    const CF_UNICODETEXT_ID: u32 = 13;
    const CF_LOCALE_ID: u32 = 16;

    struct CachedPrivacyFormats {
        presence_only: Vec<(&'static str, u32)>,
        dword_flags: Vec<(&'static str, u32)>,
    }

    struct CachedRichTextFormats {
        html_id: u32,
        rtf_id: u32,
    }

    fn encode_utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16()
            .filter(|&unit| unit != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    fn register_format_id(name: &str) -> u32 {
        let wide = encode_utf16_nul(name);
        // SAFETY: `wide` is a NUL-terminated UTF-16 buffer alive across `RegisterClipboardFormatW`.
        unsafe { RegisterClipboardFormatW(PCWSTR::from_raw(wide.as_ptr())) }
    }

    #[cfg(test)]
    pub(super) fn cached_privacy_formats_counts() -> (usize, usize, bool) {
        let formats = cached_privacy_formats();
        let all_non_zero = formats
            .presence_only
            .iter()
            .chain(formats.dword_flags.iter())
            .all(|&(_, id)| id != 0);
        (
            formats.presence_only.len(),
            formats.dword_flags.len(),
            all_non_zero,
        )
    }

    fn cached_privacy_formats() -> &'static CachedPrivacyFormats {
        static FORMATS: OnceLock<CachedPrivacyFormats> = OnceLock::new();
        FORMATS.get_or_init(|| {
            let presence_only = WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS
                .iter()
                .filter_map(|&name| {
                    let id = register_format_id(name);
                    (id != 0).then_some((name, id))
                })
                .collect();
            let dword_flags = WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS
                .iter()
                .filter_map(|&name| {
                    let id = register_format_id(name);
                    (id != 0).then_some((name, id))
                })
                .collect();
            CachedPrivacyFormats {
                presence_only,
                dword_flags,
            }
        })
    }

    fn cached_rich_text_formats() -> &'static CachedRichTextFormats {
        static FORMATS: OnceLock<CachedRichTextFormats> = OnceLock::new();
        FORMATS.get_or_init(|| CachedRichTextFormats {
            html_id: register_format_id("HTML Format"),
            rtf_id: register_format_id("Rich Text Format"),
        })
    }

    struct ClipboardOpenGuard;

    impl ClipboardOpenGuard {
        fn open() -> Option<Self> {
            for attempt in 0..3 {
                // SAFETY: `OpenClipboard(None)` associates clipboard access with the current thread;
                // on success, `ClipboardOpenGuard::drop` unconditionally pairs `CloseClipboard`.
                if unsafe { OpenClipboard(None).is_ok() } {
                    return Some(Self);
                }
                if attempt < 2 {
                    std::thread::yield_now();
                }
            }
            None
        }
    }

    impl Drop for ClipboardOpenGuard {
        fn drop(&mut self) {
            // SAFETY: Paired strictly with a successful `OpenClipboard` call on this thread.
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    struct GlobalLockGuard {
        handle: HGLOBAL,
    }

    impl Drop for GlobalLockGuard {
        fn drop(&mut self) {
            // SAFETY: Paired strictly with a successful `GlobalLock` on the same live `HGLOBAL`.
            unsafe {
                let _ = GlobalUnlock(self.handle);
            }
        }
    }

    /// Reads a little-endian `DWORD` payload from an already-opened Win32 clipboard format.
    ///
    /// # Safety
    /// The calling thread must currently hold the Win32 clipboard open via `OpenClipboard`.
    unsafe fn read_clipboard_dword_unlocked(format_id: u32) -> Option<u32> {
        // SAFETY: Caller guarantees clipboard is open; handle returned by `GetClipboardData` is
        // owned by the system clipboard and must never be freed by us.
        let handle = unsafe { GetClipboardData(format_id).ok()? };
        if handle.0.is_null() {
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        // SAFETY: `hglobal` is a live clipboard global memory handle while the clipboard is open.
        let size = unsafe { GlobalSize(hglobal) };
        if size < std::mem::size_of::<u32>() {
            return None;
        }
        // SAFETY: Locks `hglobal` to read the first 4 bytes (`DWORD`) without mutating memory.
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return None;
        }
        let _unlock_guard = GlobalLockGuard { handle: hglobal };
        // SAFETY: `size >= 4` and `locked` remains pinned until `_unlock_guard` drops.
        let bytes = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), 4) };
        decode_le_dword(bytes)
    }

    /// Copies up to `max_copy_bytes` from an already-opened Win32 clipboard format handle.
    ///
    /// # Safety
    /// The calling thread must currently hold the Win32 clipboard open via `OpenClipboard`.
    unsafe fn read_clipboard_bytes_unlocked(
        format_id: u32,
        max_copy_bytes: usize,
        reject_oversized: bool,
    ) -> Option<Vec<u8>> {
        // SAFETY: Caller guarantees clipboard is open; handle is owned by the system clipboard.
        let handle = unsafe { GetClipboardData(format_id).ok()? };
        if handle.0.is_null() {
            return None;
        }
        let hglobal = HGLOBAL(handle.0);
        // SAFETY: `hglobal` is a live clipboard memory handle while the clipboard lock is held.
        let total_size = unsafe { GlobalSize(hglobal) };
        if total_size == 0 || (reject_oversized && total_size > max_copy_bytes) {
            return None;
        }
        let copy_len = total_size.min(max_copy_bytes);
        // SAFETY: Locks `hglobal` for read-only access; `GlobalLockGuard` guarantees `GlobalUnlock`.
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return None;
        }
        let _unlock_guard = GlobalLockGuard { handle: hglobal };
        // SAFETY: `copy_len <= total_size` and `locked` remains pinned until `_unlock_guard` drops.
        let slice = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), copy_len) };
        Some(slice.to_vec())
    }

    pub(super) fn sequence_number() -> Option<u64> {
        // SAFETY: `GetClipboardSequenceNumber` is a lock-free, thread-safe Win32 query.
        // Returns 0 only when the calling process lacks `WINSTA_ACCESSCLIPBOARD` access.
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq == 0 { None } else { Some(u64::from(seq)) }
    }

    pub(super) fn has_confidential_marker() -> bool {
        let formats = cached_privacy_formats();

        for &(name, fmt_id) in &formats.presence_only {
            // SAFETY: `IsClipboardFormatAvailable` is a lock-free Win32 query for a format ID.
            if unsafe { IsClipboardFormatAvailable(fmt_id).is_ok() }
                && is_windows_confidential_format_value(name, None)
            {
                return true;
            }
        }

        let any_dword_present = formats.dword_flags.iter().any(|&(_, fmt_id)| {
            // SAFETY: `IsClipboardFormatAvailable` is a lock-free Win32 query.
            unsafe { IsClipboardFormatAvailable(fmt_id).is_ok() }
        });
        if !any_dword_present {
            return false;
        }

        let Some(_guard) = ClipboardOpenGuard::open() else {
            return false;
        };

        for &(name, fmt_id) in &formats.dword_flags {
            // SAFETY: `IsClipboardFormatAvailable` is safe while holding the clipboard lock.
            if unsafe { IsClipboardFormatAvailable(fmt_id).is_ok() } {
                // SAFETY: `_guard` holds the Win32 clipboard open on this thread.
                let dword_val = unsafe { read_clipboard_dword_unlocked(fmt_id) };
                if is_windows_confidential_format_value(name, dword_val) {
                    return true;
                }
            }
        }

        false
    }

    pub(super) fn read_atomic_text_snapshot(max_bytes: usize) -> AtomicTextSnapshotResult {
        let Some(_guard) = ClipboardOpenGuard::open() else {
            return AtomicTextSnapshotResult::RetryableFailure;
        };
        // SAFETY: `GetClipboardSequenceNumber` is a lock-free Win32 query.
        let seq_before = unsafe { GetClipboardSequenceNumber() };

        let mut snapshot = AtomicClipboardTextSnapshot {
            sequence: (seq_before != 0).then_some(u64::from(seq_before)),
            ..AtomicClipboardTextSnapshot::default()
        };

        // SAFETY: `_guard` holds the Win32 clipboard open for every format read below so all
        // formats originate from one consistent clipboard snapshot.
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT_ID).is_ok() {
                let utf16_cap = max_bytes.saturating_mul(2).saturating_add(4);
                if let Some(raw_bytes) =
                    read_clipboard_bytes_unlocked(CF_UNICODETEXT_ID, utf16_cap, false)
                {
                    let (raw_le, plain) = decode_win32_utf16le_nul_terminated(&raw_bytes);
                    snapshot.plain_utf16_le_bytes = Some(raw_le);
                    snapshot.plain_text = Some(plain);
                }
            }

            let rich = cached_rich_text_formats();
            if rich.html_id != 0
                && IsClipboardFormatAvailable(rich.html_id).is_ok()
                && let Some(raw_html) = read_clipboard_bytes_unlocked(rich.html_id, max_bytes, true)
            {
                let html = decode_win32_nul_terminated_utf8(&raw_html);
                if !html.is_empty() {
                    snapshot.html_raw = Some(html);
                }
            }

            if rich.rtf_id != 0
                && IsClipboardFormatAvailable(rich.rtf_id).is_ok()
                && let Some(raw_rtf) = read_clipboard_bytes_unlocked(rich.rtf_id, max_bytes, true)
            {
                let rtf = decode_win32_nul_terminated_utf8(&raw_rtf);
                if !rtf.is_empty() {
                    snapshot.rtf_raw = Some(rtf);
                }
            }

            if IsClipboardFormatAvailable(CF_LOCALE_ID).is_ok() {
                snapshot.locale_lcid = read_clipboard_dword_unlocked(CF_LOCALE_ID);
            }
        }

        // SAFETY: Verify the clipboard sequence did not mutate mid-snapshot.
        let seq_after = unsafe { GetClipboardSequenceNumber() };
        if seq_before != 0 && seq_after != 0 && seq_before != seq_after {
            return AtomicTextSnapshotResult::RetryableFailure;
        }

        AtomicTextSnapshotResult::Snapshot(snapshot)
    }
}

#[cfg(target_os = "windows")]
impl ClipboardBackend for WinClipboardBackend {
    fn sequence_number(&self) -> Option<u64> {
        win_impl::sequence_number()
    }

    fn has_confidential_marker(&self) -> bool {
        win_impl::has_confidential_marker()
    }

    fn read_atomic_text_snapshot(&self, max_bytes: usize) -> AtomicTextSnapshotResult {
        win_impl::read_atomic_text_snapshot(max_bytes)
    }

    fn native_png_format_name(&self) -> &'static str {
        "PNG"
    }

    fn prefer_windows_multi_format_png_write(&self) -> bool {
        true
    }

    fn read_snapshot(&self) -> Result<Option<ClipboardPayload>, PlatformError> {
        shared_read_payload_snapshot(self)
    }

    fn write_payload(
        &self,
        payload: &ClipboardPayload,
        suppressor: &SelfWriteSuppressor,
    ) -> Result<(), PlatformError> {
        shared_write_clipboard_payload(self, payload, suppressor)
    }

    fn clear(&self, suppressor: &SelfWriteSuppressor) -> Result<(), PlatformError> {
        shared_clear_clipboard(self, suppressor)
    }

    fn start_watcher(
        &self,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        start_standard_clipboard_watcher(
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
    fn win32_utf16le_utf8_and_dword_decoders_stop_at_nul_and_preserve_raw_bytes() {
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
    fn cached_privacy_formats_and_sequence_probe_work_on_windows() {
        use cbx_plat_clipboard::{
            WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
        };

        let (presence_count, dword_count, all_non_zero) = win_impl::cached_privacy_formats_counts();
        assert_eq!(presence_count, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS.len());
        assert_eq!(dword_count, WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS.len());
        assert!(all_non_zero);

        let backend = WinClipboardBackend::new();
        assert_eq!(backend.native_png_format_name(), "PNG");
        assert!(backend.prefer_windows_multi_format_png_write());
        assert!(!backend.has_deferred_word_link_object());
        if let Some(seq) = backend.sequence_number() {
            assert!(seq > 0);
        }
    }
}
