//! Windows Win32 native clipboard backend (`ClipboardBackend`) with zero third-party clipboard crate.
//!
//! Provides dedicated `HWND_MESSAGE` owner windows for non-null `OpenClipboard(Some(hwnd))`,
//! `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`) event-driven watching with burst coalescing,
//! password-manager privacy marker evaluation (`PresenceOnly` vs `DWORD == 0`), stale `CF_HDROP`
//! filtering (while bypassing blocking SMB/UNC network probes), single-lock atomic text/HTML/RTF/LCID
//! snapshots, and dual `"PNG"` + `CF_DIB` image writes.

use std::path::Path;
#[cfg(target_os = "windows")]
use std::sync::Arc;

use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError, is_network_unc_path};
#[cfg(target_os = "windows")]
use cbx_platform_shared::{
    AtomicTextSnapshotResult, execute_suppressed_clear, execute_suppressed_write,
};
use cbx_platform_shared::{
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
mod win_native {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use cbx_model::{ClipboardEventHandler, ClipboardPayload, PlatformError};
    use cbx_platform_shared::{
        AtomicClipboardTextSnapshot, AtomicTextSnapshotResult, CaptureGate, ClipboardBackend,
        ClipboardReadOutcome, ClipboardWatchSubscription, ForegroundWindowProbe,
        MAX_CLIP_TEXT_BYTES, NativeChangeProcessor, NativeClipboardProbe, RawClipboardData,
        SelfWriteSuppressor, WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS,
        WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS, classify_raw_clipboard_data,
        decode_win32_dib_to_png, encode_png_to_win32_dib, is_windows_confidential_format_value,
        sleep_interruptible, wrap_windows_cf_html,
    };
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::DataExchange::{
        AddClipboardFormatListener, CloseClipboard, EmptyClipboard, EnumClipboardFormats,
        GetClipboardData, GetClipboardFormatNameW, GetClipboardSequenceNumber,
        IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
        RemoveClipboardFormatListener, SetClipboardData,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
        HWND_MESSAGE, MSG, PM_REMOVE, PeekMessageW, PostMessageW, RegisterClassW, TranslateMessage,
        WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLIPBOARDUPDATE, WM_QUIT, WNDCLASSW,
    };
    use windows::core::PCWSTR;

    use super::{
        decode_le_dword, decode_win32_nul_terminated_utf8, decode_win32_utf16le_nul_terminated,
        encode_win32_dropfiles_wide, filter_valid_hdrop_paths,
    };
    use crate::ffi::win32_hwnd::encode_utf16_nul;

    const CF_DIB_ID: u32 = 8;
    const CF_UNICODETEXT_ID: u32 = 13;
    const CF_HDROP_ID: u32 = 15;
    const CF_LOCALE_ID: u32 = 16;
    const CF_DIBV5_ID: u32 = 17;

    const OPEN_CLIPBOARD_ATTEMPTS: usize = 6;
    const OPEN_CLIPBOARD_RETRY_MS: u64 = 12;
    const WIN32_COALESCE_DELAY_MS: u64 = 90;
    const MAX_CLIP_IMAGE_RAW_BYTES: usize = 64 * 1024 * 1024;

    struct CachedPrivacyFormats {
        presence_only: Vec<(&'static str, u32)>,
        dword_flags: Vec<(&'static str, u32)>,
    }

    struct CachedCustomFormats {
        html_id: u32,
        rtf_id: u32,
        png_id: u32,
        mime_png_id: u32,
    }

    fn register_format_id(name: &str) -> u32 {
        let wide = encode_utf16_nul(name);
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 buffer alive across `RegisterClipboardFormatW`.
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

    fn cached_custom_formats() -> &'static CachedCustomFormats {
        static FORMATS: OnceLock<CachedCustomFormats> = OnceLock::new();
        FORMATS.get_or_init(|| CachedCustomFormats {
            html_id: register_format_id("HTML Format"),
            rtf_id: register_format_id("Rich Text Format"),
            png_id: register_format_id("PNG"),
            mime_png_id: register_format_id("image/png"),
        })
    }

    unsafe extern "system" fn clipboard_msg_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Forwards message-only clipboard window messages to Win32 default window procedure.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn ensure_message_window_class() -> &'static [u16] {
        static CLASS_NAME: OnceLock<Vec<u16>> = OnceLock::new();
        CLASS_NAME.get_or_init(|| {
            let name = encode_utf16_nul("ClipboardXNativeMsgWindow");
            // SAFETY: Registers a lightweight message-only window class once per process.
            unsafe {
                let hinstance = GetModuleHandleW(None).unwrap_or_default();
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(clipboard_msg_wndproc),
                    hInstance: hinstance.into(),
                    lpszClassName: PCWSTR::from_raw(name.as_ptr()),
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);
            }
            name
        })
    }

    struct OwnedMessageWindow(HWND);

    impl OwnedMessageWindow {
        fn create() -> Option<Self> {
            let class_name = ensure_message_window_class();
            // SAFETY: Creates a hidden `HWND_MESSAGE` window owned by the calling thread so every
            // `OpenClipboard(Some(hwnd))` call passes a valid non-null process HWND.
            let hwnd = unsafe {
                let hinstance = GetModuleHandleW(None).unwrap_or_default();
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    PCWSTR::from_raw(class_name.as_ptr()),
                    PCWSTR::null(),
                    WINDOW_STYLE::default(),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(hinstance.into()),
                    None,
                )
                .ok()?
            };
            if hwnd.0.is_null() {
                None
            } else {
                Some(Self(hwnd))
            }
        }
    }

    impl Drop for OwnedMessageWindow {
        fn drop(&mut self) {
            if !self.0.0.is_null() {
                // SAFETY: Destroys the thread-owned message-only window created in `create`.
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
    }

    thread_local! {
        static THREAD_CLIPBOARD_HWND: RefCell<Option<OwnedMessageWindow>> = const { RefCell::new(None) };
    }

    fn current_thread_owner_hwnd() -> Option<HWND> {
        THREAD_CLIPBOARD_HWND.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if borrow.is_none() {
                *borrow = OwnedMessageWindow::create();
            }
            borrow.as_ref().map(|w| w.0)
        })
    }

    struct ClipboardOpenGuard;

    impl ClipboardOpenGuard {
        fn open() -> Option<Self> {
            let owner_hwnd = current_thread_owner_hwnd()?;
            Self::open_with_hwnd(owner_hwnd)
        }

        fn open_with_hwnd(owner_hwnd: HWND) -> Option<Self> {
            for attempt in 0..OPEN_CLIPBOARD_ATTEMPTS {
                // SAFETY: Passes a valid non-null `HWND_MESSAGE` owned by the current thread;
                // `Drop` unconditionally pairs `CloseClipboard`.
                if unsafe { OpenClipboard(Some(owner_hwnd)).is_ok() } {
                    return Some(Self);
                }
                if attempt + 1 < OPEN_CLIPBOARD_ATTEMPTS {
                    thread::sleep(Duration::from_millis(OPEN_CLIPBOARD_RETRY_MS));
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
        // SAFETY: Caller guarantees clipboard is open; handle is owned by the system clipboard.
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
        // SAFETY: Locks `hglobal` to read 4 bytes (`DWORD`) without mutating memory.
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

    /// Enumerates all advertised Win32 clipboard format names while the clipboard lock is open.
    ///
    /// # Safety
    /// The calling thread must currently hold the Win32 clipboard open via `OpenClipboard`.
    unsafe fn enumerate_format_names_unlocked() -> Vec<String> {
        let mut names = Vec::new();
        let mut fmt = 0u32;
        let mut name_buf = [0u16; 256];
        for _ in 0..128 {
            // SAFETY: `EnumClipboardFormats` iterates registered formats while clipboard is open.
            fmt = unsafe { EnumClipboardFormats(fmt) };
            if fmt == 0 {
                break;
            }
            let standard_label = match fmt {
                1 => Some("CF_TEXT"),
                2 => Some("CF_BITMAP"),
                7 => Some("CF_OEMTEXT"),
                CF_DIB_ID => Some("CF_DIB"),
                CF_UNICODETEXT_ID => Some("CF_UNICODETEXT"),
                CF_HDROP_ID => Some("CF_HDROP"),
                CF_LOCALE_ID => Some("CF_LOCALE"),
                CF_DIBV5_ID => Some("CF_DIBV5"),
                _ => None,
            };
            if let Some(std_name) = standard_label {
                names.push(std_name.to_owned());
                continue;
            }
            // SAFETY: `GetClipboardFormatNameW` writes at most `name_buf.len()` UTF-16 code units.
            let len = unsafe { GetClipboardFormatNameW(fmt, &mut name_buf) };
            if len > 0 && (len as usize) <= name_buf.len() {
                names.push(String::from_utf16_lossy(&name_buf[..len as usize]));
            }
        }
        names
    }

    /// Checks OS confidential markers inside an already-opened Win32 clipboard session.
    ///
    /// # Safety
    /// The calling thread must currently hold the Win32 clipboard open via `OpenClipboard`.
    unsafe fn check_confidential_unlocked() -> bool {
        let formats = cached_privacy_formats();
        for &(name, fmt_id) in &formats.presence_only {
            // SAFETY: `IsClipboardFormatAvailable` is safe while holding the clipboard lock.
            if unsafe { IsClipboardFormatAvailable(fmt_id).is_ok() }
                && is_windows_confidential_format_value(name, None)
            {
                return true;
            }
        }
        for &(name, fmt_id) in &formats.dword_flags {
            // SAFETY: Safe query while clipboard is open.
            if unsafe { IsClipboardFormatAvailable(fmt_id).is_ok() } {
                // SAFETY: Clipboard is open on the current thread.
                let dword_val = unsafe { read_clipboard_dword_unlocked(fmt_id) };
                if is_windows_confidential_format_value(name, dword_val) {
                    return true;
                }
            }
        }
        false
    }

    /// Reads `CF_HDROP` file paths inside an already-opened Win32 clipboard session.
    ///
    /// # Safety
    /// The calling thread must currently hold the Win32 clipboard open via `OpenClipboard`.
    unsafe fn read_hdrop_paths_unlocked() -> Vec<String> {
        // SAFETY: Caller holds clipboard open; handle is owned by the system clipboard.
        let Ok(handle) = (unsafe { GetClipboardData(CF_HDROP_ID) }) else {
            return Vec::new();
        };
        if handle.0.is_null() {
            return Vec::new();
        }
        let hdrop = HDROP(handle.0);
        // SAFETY: `0xFFFF_FFFF` queries the number of dropped files in `hdrop`.
        let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
        if count == 0 || count > 4_096 {
            return Vec::new();
        }
        let mut paths = Vec::with_capacity(count as usize);
        for idx in 0..count {
            // SAFETY: Passing `None` queries the required character count (excluding NUL).
            let char_len = unsafe { DragQueryFileW(hdrop, idx, None) };
            if char_len == 0 || char_len > 32_768 {
                continue;
            }
            let mut wide = vec![0u16; (char_len as usize) + 1];
            // SAFETY: `wide` is sized to `char_len + 1` UTF-16 code units.
            let copied = unsafe { DragQueryFileW(hdrop, idx, Some(&mut wide)) };
            if copied > 0 && (copied as usize) < wide.len() {
                let path_str = String::from_utf16_lossy(&wide[..copied as usize]);
                if !path_str.trim().is_empty() {
                    paths.push(path_str);
                }
            }
        }
        filter_valid_hdrop_paths(paths)
    }

    /// Reads an atomic text/HTML/RTF/locale snapshot from an already-opened Win32 clipboard.
    ///
    /// # Safety
    /// The calling thread must currently hold the Win32 clipboard open via `OpenClipboard`.
    unsafe fn read_atomic_text_unlocked(
        seq_before: u32,
        max_bytes: usize,
    ) -> AtomicClipboardTextSnapshot {
        let mut snapshot = AtomicClipboardTextSnapshot {
            sequence: (seq_before != 0).then_some(u64::from(seq_before)),
            ..AtomicClipboardTextSnapshot::default()
        };
        let custom = cached_custom_formats();

        // SAFETY: Clipboard is open on the current thread throughout this block.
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
            if custom.html_id != 0
                && IsClipboardFormatAvailable(custom.html_id).is_ok()
                && let Some(raw_html) =
                    read_clipboard_bytes_unlocked(custom.html_id, max_bytes, true)
            {
                let html = decode_win32_nul_terminated_utf8(&raw_html);
                if !html.is_empty() {
                    snapshot.html_raw = Some(html);
                }
            }
            if custom.rtf_id != 0
                && IsClipboardFormatAvailable(custom.rtf_id).is_ok()
                && let Some(raw_rtf) = read_clipboard_bytes_unlocked(custom.rtf_id, max_bytes, true)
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
        snapshot
    }

    pub(super) fn sequence_number() -> Option<u64> {
        // SAFETY: `GetClipboardSequenceNumber` is a lock-free, thread-safe Win32 query.
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq == 0 { None } else { Some(u64::from(seq)) }
    }

    pub(super) fn has_confidential_marker() -> bool {
        let formats = cached_privacy_formats();
        for &(name, fmt_id) in &formats.presence_only {
            // SAFETY: `IsClipboardFormatAvailable` is a lock-free Win32 query.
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
        // SAFETY: `_guard` holds the clipboard open with a valid thread message HWND.
        unsafe { check_confidential_unlocked() }
    }

    pub(super) fn read_atomic_text_snapshot(max_bytes: usize) -> AtomicTextSnapshotResult {
        let Some(_guard) = ClipboardOpenGuard::open() else {
            return AtomicTextSnapshotResult::RetryableFailure;
        };
        // SAFETY: Lock-free sequence query before reading formats.
        let seq_before = unsafe { GetClipboardSequenceNumber() };
        // SAFETY: `_guard` holds the Win32 clipboard open.
        let snapshot = unsafe { read_atomic_text_unlocked(seq_before, max_bytes) };
        // SAFETY: Lock-free sequence query after reading formats.
        let seq_after = unsafe { GetClipboardSequenceNumber() };
        if seq_before != 0 && seq_after != 0 && seq_before != seq_after {
            return AtomicTextSnapshotResult::RetryableFailure;
        }
        AtomicTextSnapshotResult::Snapshot(snapshot)
    }

    fn probe_transaction_with_optional_hwnd(
        explicit_hwnd: Option<HWND>,
        check_confidential: bool,
        source_app_name: Option<&str>,
        source_app_id: Option<&str>,
    ) -> NativeClipboardProbe {
        let guard = match explicit_hwnd {
            Some(hwnd) => ClipboardOpenGuard::open_with_hwnd(hwnd),
            None => ClipboardOpenGuard::open(),
        };
        let Some(clip_guard) = guard else {
            return NativeClipboardProbe::Busy("Win32 OpenClipboard contended".to_owned());
        };

        // SAFETY: `clip_guard` holds the Win32 clipboard open on this thread.
        let seq_before = unsafe { GetClipboardSequenceNumber() };
        // SAFETY: `clip_guard` holds the clipboard open.
        if check_confidential && unsafe { check_confidential_unlocked() } {
            return NativeClipboardProbe::ConfidentialBlocked;
        }

        // SAFETY: `clip_guard` holds the clipboard open for atomic multi-format extraction.
        let (formats, files, atomic_text, native_png, raw_dib) = unsafe {
            let formats = enumerate_format_names_unlocked();
            let files = if IsClipboardFormatAvailable(CF_HDROP_ID).is_ok() {
                read_hdrop_paths_unlocked()
            } else {
                Vec::new()
            };

            let custom = cached_custom_formats();
            let atomic_text = read_atomic_text_unlocked(seq_before, MAX_CLIP_TEXT_BYTES);

            let native_png = if custom.png_id != 0
                && IsClipboardFormatAvailable(custom.png_id).is_ok()
            {
                read_clipboard_bytes_unlocked(custom.png_id, MAX_CLIP_IMAGE_RAW_BYTES, true)
            } else if custom.mime_png_id != 0
                && IsClipboardFormatAvailable(custom.mime_png_id).is_ok()
            {
                read_clipboard_bytes_unlocked(custom.mime_png_id, MAX_CLIP_IMAGE_RAW_BYTES, true)
            } else {
                None
            };

            let raw_dib = if native_png.is_none() {
                if IsClipboardFormatAvailable(CF_DIBV5_ID).is_ok() {
                    read_clipboard_bytes_unlocked(CF_DIBV5_ID, MAX_CLIP_IMAGE_RAW_BYTES, true)
                        .or_else(|| {
                            read_clipboard_bytes_unlocked(CF_DIB_ID, MAX_CLIP_IMAGE_RAW_BYTES, true)
                        })
                } else if IsClipboardFormatAvailable(CF_DIB_ID).is_ok() {
                    read_clipboard_bytes_unlocked(CF_DIB_ID, MAX_CLIP_IMAGE_RAW_BYTES, true)
                } else {
                    None
                }
            } else {
                None
            };

            (formats, files, atomic_text, native_png, raw_dib)
        };

        // SAFETY: Verifies the clipboard did not mutate mid-lock before releasing `clip_guard`.
        let seq_after = unsafe { GetClipboardSequenceNumber() };
        drop(clip_guard);
        if seq_before != 0 && seq_after != 0 && seq_before != seq_after {
            return NativeClipboardProbe::Busy("clipboard sequence drifted mid-read".to_owned());
        }

        let has_image = native_png.is_some() || raw_dib.is_some();
        let raw = RawClipboardData {
            formats: formats.clone(),
            files,
            atomic_text: Some(atomic_text),
            has_image,
            native_png,
            ..RawClipboardData::default()
        };

        let outcome = classify_raw_clipboard_data(
            raw,
            source_app_name,
            source_app_id,
            || match read_atomic_text_snapshot(MAX_CLIP_TEXT_BYTES) {
                AtomicTextSnapshotResult::Snapshot(next) => Some(next),
                AtomicTextSnapshotResult::RetryableFailure
                | AtomicTextSnapshotResult::Unsupported => None,
            },
            move || raw_dib.as_deref().and_then(decode_win32_dib_to_png),
        );

        NativeClipboardProbe::Ready {
            formats,
            os_confidential: false,
            outcome,
        }
    }

    pub(super) fn read_snapshot() -> Result<Option<ClipboardPayload>, PlatformError> {
        match probe_transaction_with_optional_hwnd(None, false, None, None) {
            NativeClipboardProbe::Ready {
                outcome: ClipboardReadOutcome::Captured(payload, _),
                ..
            } => Ok(Some(payload)),
            NativeClipboardProbe::Ready { .. } | NativeClipboardProbe::ConfidentialBlocked => {
                Ok(None)
            }
            NativeClipboardProbe::Busy(err) => Err(PlatformError::Clipboard(err)),
        }
    }

    /// Allocates moveable global memory and places `bytes` onto an already-opened Win32 clipboard.
    ///
    /// # Safety
    /// The calling thread must hold the Win32 clipboard open and own it via `EmptyClipboard`.
    unsafe fn set_clipboard_bytes_unlocked(
        format_id: u32,
        bytes: &[u8],
    ) -> Result<(), PlatformError> {
        if format_id == 0 {
            return Err(PlatformError::Clipboard(
                "invalid zero Win32 clipboard format ID".to_owned(),
            ));
        }
        // SAFETY: Allocates moveable global heap block sized to `bytes.len().max(1)`.
        let hglobal = unsafe {
            GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))
                .map_err(|err| PlatformError::Clipboard(format!("GlobalAlloc failed: {err}")))?
        };
        // SAFETY: Locks newly allocated `hglobal` to copy `bytes`.
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            // SAFETY: `SetClipboardData` was not called yet; we still own `hglobal` and must free it.
            unsafe {
                let _ = GlobalFree(Some(hglobal));
            }
            return Err(PlatformError::Clipboard(
                "GlobalLock returned null".to_owned(),
            ));
        }
        if !bytes.is_empty() {
            // SAFETY: `locked` has at least `bytes.len()` writable bytes and does not overlap `bytes`.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), locked.cast::<u8>(), bytes.len());
            }
        }
        // SAFETY: Unlocks `hglobal` prior to transferring ownership to `SetClipboardData`.
        unsafe {
            let _ = GlobalUnlock(hglobal);
        }

        // SAFETY: Transfers ownership of `hglobal` to the OS clipboard on `Ok`; on `Err`, we free it.
        let set_res = unsafe { SetClipboardData(format_id, Some(HANDLE(hglobal.0))) };
        if let Err(err) = set_res {
            // SAFETY: `SetClipboardData` failed, so ownership remained with the caller.
            unsafe {
                let _ = GlobalFree(Some(hglobal));
            }
            return Err(PlatformError::Clipboard(format!(
                "SetClipboardData({format_id}) failed: {err}"
            )));
        }
        Ok(())
    }

    fn encode_utf16le_nul_bytes(text: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(2));
        for unit in text.encode_utf16() {
            if unit != 0 {
                out.extend_from_slice(&unit.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    pub(super) fn clear_clipboard() -> Result<(), PlatformError> {
        let _guard = ClipboardOpenGuard::open().ok_or_else(|| {
            PlatformError::Clipboard("OpenClipboard failed while clearing clipboard".to_owned())
        })?;
        // SAFETY: `_guard` opened the clipboard with a valid non-null thread message window HWND.
        unsafe {
            EmptyClipboard()
                .map_err(|err| PlatformError::Clipboard(format!("EmptyClipboard failed: {err}")))
        }
    }

    pub(super) fn write_payload(payload: &ClipboardPayload) -> Result<(), PlatformError> {
        let precomputed_dib = match payload {
            ClipboardPayload::Image { png_bytes, .. } => encode_png_to_win32_dib(png_bytes).ok(),
            _ => None,
        };

        let _guard = ClipboardOpenGuard::open().ok_or_else(|| {
            PlatformError::Clipboard("OpenClipboard failed while writing payload".to_owned())
        })?;
        // SAFETY: `_guard` opened the clipboard with a valid non-null thread message window HWND.
        unsafe {
            EmptyClipboard()
                .map_err(|err| PlatformError::Clipboard(format!("EmptyClipboard failed: {err}")))?;
        }

        let custom = cached_custom_formats();

        // SAFETY: `_guard` holds the emptied clipboard open on this thread for every format write.
        unsafe {
            match payload {
                ClipboardPayload::Text { plain } => {
                    let utf16 = encode_utf16le_nul_bytes(plain);
                    set_clipboard_bytes_unlocked(CF_UNICODETEXT_ID, &utf16)?;
                }
                ClipboardPayload::RichText { plain, html, rtf } => {
                    let utf16 = encode_utf16le_nul_bytes(plain);
                    set_clipboard_bytes_unlocked(CF_UNICODETEXT_ID, &utf16)?;
                    if let Some(h) = html
                        && custom.html_id != 0
                    {
                        let mut cf_html = wrap_windows_cf_html(h).into_bytes();
                        cf_html.push(0);
                        if !cf_html.is_empty() {
                            let _ = set_clipboard_bytes_unlocked(custom.html_id, &cf_html);
                        }
                    }
                    if let Some(r) = rtf
                        && !r.is_empty()
                        && custom.rtf_id != 0
                    {
                        let mut rtf_bytes = r.as_bytes().to_vec();
                        rtf_bytes.push(0);
                        let _ = set_clipboard_bytes_unlocked(custom.rtf_id, &rtf_bytes);
                    }
                }
                ClipboardPayload::Image { png_bytes, .. } => {
                    let png_ok = if custom.png_id != 0 {
                        set_clipboard_bytes_unlocked(custom.png_id, png_bytes).is_ok()
                    } else {
                        false
                    };
                    let dib_ok = if let Some(ref dib) = precomputed_dib {
                        set_clipboard_bytes_unlocked(CF_DIB_ID, dib).is_ok()
                    } else {
                        false
                    };
                    if !png_ok && !dib_ok {
                        return Err(PlatformError::Clipboard(
                            "failed to write both PNG and CF_DIB image formats".to_owned(),
                        ));
                    }
                }
                ClipboardPayload::Files { paths } => {
                    let drop_bytes = encode_win32_dropfiles_wide(paths);
                    set_clipboard_bytes_unlocked(CF_HDROP_ID, &drop_bytes)?;
                }
            }
        }
        Ok(())
    }

    struct WinNativeWatcherSubscription {
        stop_flag: Arc<AtomicBool>,
        hwnd_raw: isize,
        worker: Mutex<Option<JoinHandle<()>>>,
    }

    impl ClipboardWatchSubscription for WinNativeWatcherSubscription {
        fn stop(&mut self) {
            self.stop_flag.store(true, Ordering::Release);
            if self.hwnd_raw != 0 {
                let hwnd = HWND(self.hwnd_raw as *mut c_void);
                // SAFETY: `PostMessageW` is thread-safe and wakes the listener thread's `GetMessageW`.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Ok(mut slot) = self.worker.lock()
                && let Some(handle) = slot.take()
                && handle.thread().id() != thread::current().id()
            {
                let _ = handle.join();
            }
        }
    }

    impl Drop for WinNativeWatcherSubscription {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub(super) fn start_native_watcher(
        backend: Arc<dyn ClipboardBackend>,
        gate: CaptureGate,
        suppressor: SelfWriteSuppressor,
        foreground_probe: ForegroundWindowProbe,
        on_event: ClipboardEventHandler,
    ) -> Result<Box<dyn ClipboardWatchSubscription>, PlatformError> {
        let processor =
            NativeChangeProcessor::new(backend, gate, suppressor, foreground_probe, on_event);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let (init_tx, init_rx) = mpsc::sync_channel::<Result<isize, String>>(1);

        let handle = thread::Builder::new()
            .name("cbx-win32-clipboard-listener".to_owned())
            .spawn(move || {
                let Some(msg_win) = OwnedMessageWindow::create() else {
                    let _ = init_tx.send(Err("CreateWindowExW(HWND_MESSAGE) failed".to_owned()));
                    return;
                };
                let hwnd = msg_win.0;
                // SAFETY: Registers `hwnd` with Win32 clipboard notifications on the owning thread.
                if let Err(err) = unsafe { AddClipboardFormatListener(hwnd) } {
                    let _ = init_tx.send(Err(format!("AddClipboardFormatListener failed: {err}")));
                    return;
                }
                let _ = init_tx.send(Ok(hwnd.0 as isize));

                let mut msg = MSG::default();
                while !worker_stop.load(Ordering::Acquire) {
                    // SAFETY: Blocks at 0% CPU until a message arrives for this thread or `WM_QUIT` is posted.
                    let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                    if status.0 <= 0 || worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    if msg.message == WM_CLIPBOARDUPDATE {
                        // Coalesce bursty multi-step clipboard updates (Excel, WPS, browsers) before
                        // opening the clipboard so source applications never observe lock contention.
                        if !sleep_interruptible(&worker_stop, WIN32_COALESCE_DELAY_MS) {
                            break;
                        }
                        let mut pending = MSG::default();
                        // SAFETY: Drains redundant queued `WM_CLIPBOARDUPDATE` messages on this thread.
                        while unsafe {
                            PeekMessageW(
                                &mut pending,
                                None,
                                WM_CLIPBOARDUPDATE,
                                WM_CLIPBOARDUPDATE,
                                PM_REMOVE,
                            )
                            .as_bool()
                        } {}

                        if worker_stop.load(Ordering::Acquire) {
                            break;
                        }
                        processor.process_change(
                            WIN32_COALESCE_DELAY_MS,
                            |check_conf, app_name, app_id| {
                                probe_transaction_with_optional_hwnd(
                                    Some(hwnd),
                                    check_conf,
                                    app_name,
                                    app_id,
                                )
                            },
                        );
                    } else {
                        // SAFETY: Standard Win32 message translation and dispatch for `msg_win`.
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                }

                // SAFETY: Unregisters `hwnd` before `msg_win` drops and calls `DestroyWindow`.
                unsafe {
                    let _ = RemoveClipboardFormatListener(hwnd);
                }
                drop(msg_win);
            })
            .map_err(|err| {
                PlatformError::Clipboard(format!("spawn Win32 clipboard watcher failed: {err}"))
            })?;

        match init_rx.recv() {
            Ok(Ok(hwnd_raw)) => Ok(Box::new(WinNativeWatcherSubscription {
                stop_flag,
                hwnd_raw,
                worker: Mutex::new(Some(handle)),
            })),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(PlatformError::Clipboard(err))
            }
            Err(err) => {
                let _ = handle.join();
                Err(PlatformError::Clipboard(format!(
                    "Win32 clipboard watcher initialization channel closed: {err}"
                )))
            }
        }
    }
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
    use cbx_platform_shared::{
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
        use cbx_platform_shared::{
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
