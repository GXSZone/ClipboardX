//! Windows system capabilities, clipboard privacy/sequence probes, single-instance mutex,
//! working-set trimming, local timezone, atomic directory swap, native confirm dialog, and
//! Windows Shell URL/file integration.

#![allow(unsafe_code)]

use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use clipboardx_model::{PlatformCapabilities, PlatformError};
use clipboardx_platform_shared::privacy_markers::{
    WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS, WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS,
    is_windows_confidential_format_value,
};
use clipboardx_platform_shared::{
    AtomicClipboardTextSnapshot, AtomicTextSnapshotResult, SystemBackend,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, GetClipboardSequenceNumber, IsClipboardFormatAvailable,
    OpenClipboard, RegisterClipboardFormatW,
};
use windows::Win32::System::Memory::{
    GlobalLock, GlobalSize, GlobalUnlock, SETPROCESSWORKINGSETSIZEEX_FLAGS,
    SetProcessWorkingSetSizeEx,
};
use windows::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
use windows::Win32::UI::WindowsAndMessaging::{
    IDOK, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND, MESSAGEBOX_RESULT, MessageBoxW,
};
use windows::core::PCWSTR;

use crate::WindowsBackend;

/// Suppresses transient console windows when spawning Windows helper utilities (`rundll32`).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// Win32 standard clipboard format ID for `CF_UNICODETEXT`.
const CF_UNICODETEXT_ID: u32 = 13;
/// Win32 standard clipboard format ID for `CF_LOCALE`.
const CF_LOCALE_ID: u32 = 16;

/// Owned Win32 named mutex handle enforcing single-instance execution per Windows user session.
#[derive(Debug)]
pub struct SingleInstanceHandle(isize);

impl Drop for SingleInstanceHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            close_mutex_handle(self.0);
            self.0 = 0;
        }
    }
}

impl SystemBackend for WindowsBackend {
    type SingleInstanceHandle = SingleInstanceHandle;

    fn detect_capabilities() -> PlatformCapabilities {
        PlatformCapabilities::windows_desktop()
    }

    fn has_confidential_clipboard_marker() -> bool {
        has_confidential_marker()
    }

    fn is_secure_event_input_enabled() -> bool {
        false
    }

    fn clipboard_sequence_number() -> Option<u64> {
        // SAFETY: `GetClipboardSequenceNumber` is a lock-free, thread-safe Win32 query.
        // Returns 0 only when the caller lacks `WINSTA_ACCESSCLIPBOARD` access.
        let seq = unsafe { GetClipboardSequenceNumber() };
        if seq == 0 { None } else { Some(u64::from(seq)) }
    }

    fn read_atomic_text_snapshot(max_bytes: usize) -> AtomicTextSnapshotResult {
        read_atomic_text_snapshot_impl(max_bytes)
    }

    fn local_utc_offset_seconds() -> i32 {
        local_utc_offset_seconds()
    }

    fn trim_process_working_set() {
        trim_process_working_set();
    }

    fn try_acquire_single_instance() -> Option<Self::SingleInstanceHandle> {
        try_acquire_single_instance_mutex().map(SingleInstanceHandle)
    }

    fn release_single_instance(handle: &mut Self::SingleInstanceHandle) {
        if handle.0 != 0 {
            close_mutex_handle(handle.0);
            handle.0 = 0;
        }
    }

    fn atomic_swap_directories(a: &Path, b: &Path) -> io::Result<()> {
        atomic_swap_directories_impl(a, b)
    }

    fn show_native_confirm_dialog(
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        show_native_confirm_dialog_impl(title, message, confirm_label)
    }

    fn open_external_url(url: &str) -> Result<(), PlatformError> {
        open_external_url_impl(url)
    }

    fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError> {
        reveal_file_in_os_impl(raw_path)
    }
}

struct CachedPrivacyFormats {
    presence_only: Vec<(&'static str, u32)>,
    dword_flags: Vec<(&'static str, u32)>,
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

struct ClipboardOpenGuard;

impl ClipboardOpenGuard {
    fn open() -> Option<Self> {
        for attempt in 0..3 {
            // SAFETY: `OpenClipboard(None)` associates clipboard access with the current task;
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
    // SAFETY: `size >= 4` and `locked` is valid for reading 4 bytes while locked.
    let bytes = unsafe { std::slice::from_raw_parts(locked.cast::<u8>(), 4) };
    let value = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    // SAFETY: Pairs `GlobalLock(hglobal)` before releasing the clipboard.
    unsafe {
        let _ = GlobalUnlock(hglobal);
    }
    Some(value)
}

struct CachedRichTextFormats {
    html_id: u32,
    rtf_id: u32,
}

fn cached_rich_text_formats() -> &'static CachedRichTextFormats {
    static FORMATS: OnceLock<CachedRichTextFormats> = OnceLock::new();
    FORMATS.get_or_init(|| CachedRichTextFormats {
        html_id: register_format_id("HTML Format"),
        rtf_id: register_format_id("Rich Text Format"),
    })
}

/// Decodes a Win32 `CF_UNICODETEXT` byte buffer up to the first NUL UTF-16 code unit within
/// `GlobalSize` bounds, returning both the raw pre-NUL UTF-16LE bytes and the UTF-8 string.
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
fn decode_win32_nul_terminated_utf8(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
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

/// Copies up to `max_bytes` from an already-opened Win32 clipboard format handle.
/// Returns `None` when the format is absent, empty, or exceeds `reject_above_bytes` when set.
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
    if total_size == 0 {
        return None;
    }
    if reject_oversized && total_size > max_copy_bytes {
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

fn read_atomic_text_snapshot_impl(max_bytes: usize) -> AtomicTextSnapshotResult {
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
    // formats come from one consistent clipboard snapshot.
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

fn has_confidential_marker() -> bool {
    let formats = cached_privacy_formats();

    // Fast path 1: presence-only markers require no `OpenClipboard` lock.
    for &(name, fmt_id) in &formats.presence_only {
        // SAFETY: `IsClipboardFormatAvailable` is a lock-free Win32 query for an integer format ID.
        if unsafe { IsClipboardFormatAvailable(fmt_id).is_ok() }
            && is_windows_confidential_format_value(name, None)
        {
            return true;
        }
    }

    // Fast path 2: check lock-free whether any DWORD-flag marker is present before opening clipboard.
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
        // SAFETY: `IsClipboardFormatAvailable` is safe with or without clipboard lock.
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

fn local_utc_offset_seconds() -> i32 {
    let mut tzi = TIME_ZONE_INFORMATION::default();
    // SAFETY: `GetTimeZoneInformation` writes into a valid stack `TIME_ZONE_INFORMATION`.
    let mode = unsafe { GetTimeZoneInformation(&mut tzi) };
    if mode == u32::MAX {
        return 0;
    }
    let bias_minutes = match mode {
        1 => tzi.Bias + tzi.StandardBias,
        2 => tzi.Bias + tzi.DaylightBias,
        _ => tzi.Bias,
    };
    -bias_minutes.saturating_mul(60)
}

fn trim_process_working_set() {
    // SAFETY: Passing `usize::MAX` (`-1`) for both minimum and maximum working set sizes
    // to `SetProcessWorkingSetSizeEx` on `GetCurrentProcess()` is the documented Win32 API
    // to cooperatively trim idle pages from the current process working set.
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

fn try_acquire_single_instance_mutex() -> Option<isize> {
    let name_utf16 = encode_utf16_nul("Local\\ClipboardX_SingleInstance_v1");
    // SAFETY: `name_utf16` is a valid null-terminated UTF-16 buffer alive across `CreateMutexW`;
    // `GetLastError()` immediately inspects whether another process already owns the named mutex.
    unsafe {
        let handle = CreateMutexW(None, false, PCWSTR(name_utf16.as_ptr())).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(handle);
            None
        } else {
            Some(handle.0 as isize)
        }
    }
}

fn close_mutex_handle(raw_handle: isize) {
    if raw_handle != 0 {
        // SAFETY: `raw_handle` was returned by `CreateMutexW` and owned uniquely by `SingleInstanceHandle`.
        unsafe {
            let _ = CloseHandle(HANDLE(raw_handle as *mut core::ffi::c_void));
        }
    }
}

fn unique_swap_backup_path(anchor: &Path) -> io::Result<PathBuf> {
    static NEXT_SEQ: AtomicU64 = AtomicU64::new(1);

    let parent = anchor.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "directory to swap has no parent directory",
        )
    })?;
    let stem = anchor
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("dir");
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);

    for _ in 0..16 {
        let seq = NEXT_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.swap-{pid}-{nanos}-{seq}"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique temporary swap path",
    ))
}

fn atomic_swap_directories_impl(a: &Path, b: &Path) -> io::Result<()> {
    if a == b {
        return Ok(());
    }
    if !a.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("source directory does not exist: {}", a.display()),
        ));
    }
    if !b.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("target directory does not exist: {}", b.display()),
        ));
    }

    let backup = unique_swap_backup_path(a)?;
    std::fs::rename(a, &backup)?;

    if let Err(err) = std::fs::rename(b, a) {
        let _ = std::fs::rename(&backup, a);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&backup, b) {
        let _ = std::fs::rename(a, b);
        let _ = std::fs::rename(&backup, a);
        return Err(err);
    }

    Ok(())
}

fn show_native_confirm_dialog_impl(
    title: &str,
    message: &str,
    confirm_label: &str,
) -> io::Result<bool> {
    let body = if confirm_label.trim().is_empty() {
        message.to_owned()
    } else {
        format!("{message}\n\n[OK = {}]", confirm_label.trim())
    };
    let title_w = encode_utf16_nul(title);
    let body_w = encode_utf16_nul(&body);

    // SAFETY: Both `body_w` and `title_w` are NUL-terminated UTF-16 buffers alive for the
    // synchronous `MessageBoxW` call; `None` owner HWND is explicitly permitted by Win32.
    let res = unsafe {
        MessageBoxW(
            None,
            PCWSTR(body_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OKCANCEL | MB_ICONWARNING | MB_SETFOREGROUND,
        )
    };
    if res == MESSAGEBOX_RESULT(0) {
        Err(io::Error::last_os_error())
    } else {
        Ok(res == IDOK)
    }
}

fn open_external_url_impl(url: &str) -> Result<(), PlatformError> {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return Err(PlatformError::Unsupported(
            "only http and https URLs can be opened externally".to_owned(),
        ));
    }

    let mut cmd = std::process::Command::new("rundll32");
    cmd.args(["url.dll,FileProtocolHandler", trimmed])
        .creation_flags(CREATE_NO_WINDOW);
    cmd.spawn()
        .map_err(|err| PlatformError::Unsupported(format!("open browser failed: {err}")))?;
    Ok(())
}

fn reveal_file_in_os_impl(raw_path: &str) -> Result<(), PlatformError> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::Unsupported("empty file path".to_owned()));
    }
    let target = Path::new(trimmed);
    if !target.exists() {
        if let Some(parent) = target.parent().filter(|p| p.exists()) {
            return open_directory_in_explorer(parent);
        }
        return Err(PlatformError::Unsupported(
            "target file or directory does not exist".to_owned(),
        ));
    }

    if target.is_dir() {
        return open_directory_in_explorer(target);
    }

    let normalized = trimmed.replace('/', "\\");
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.arg(format!("/select,{normalized}"));
    cmd.spawn()
        .map_err(|err| PlatformError::Unsupported(format!("reveal file failed: {err}")))?;
    Ok(())
}

fn open_directory_in_explorer(dir: &Path) -> Result<(), PlatformError> {
    let mut cmd = std::process::Command::new("explorer.exe");
    cmd.arg(dir);
    cmd.spawn()
        .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_privacy_formats_register_non_zero_win32_ids() {
        let formats = cached_privacy_formats();
        assert_eq!(
            formats.presence_only.len(),
            WINDOWS_PRESENCE_CONFIDENTIAL_FORMATS.len()
        );
        assert_eq!(
            formats.dword_flags.len(),
            WINDOWS_DWORD_FLAG_CONFIDENTIAL_FORMATS.len()
        );
        for &(_, id) in formats
            .presence_only
            .iter()
            .chain(formats.dword_flags.iter())
        {
            assert_ne!(id, 0);
        }
    }

    #[test]
    fn clipboard_sequence_number_and_utc_offset_succeed_on_windows() {
        // Headless CI runners without an interactive window station legitimately return 0 (`None`).
        if let Some(seq) = WindowsBackend::clipboard_sequence_number() {
            assert!(seq > 0);
        }
        let offset = WindowsBackend::local_utc_offset_seconds();
        assert!((-14 * 3600..=14 * 3600).contains(&offset));
    }

    #[test]
    fn atomic_swap_directories_exchanges_contents_and_rejects_missing_dirs() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "clipboardx-win-swap-{}-{nanos}",
            std::process::id()
        ));
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        assert!(std::fs::create_dir_all(&dir_a).is_ok());
        assert!(std::fs::create_dir_all(&dir_b).is_ok());
        assert!(std::fs::write(dir_a.join("marker.txt"), b"from-a").is_ok());
        assert!(std::fs::write(dir_b.join("marker.txt"), b"from-b").is_ok());

        let swap_res = WindowsBackend::atomic_swap_directories(&dir_a, &dir_b);
        assert!(swap_res.is_ok());
        assert_eq!(
            std::fs::read_to_string(dir_a.join("marker.txt")).ok(),
            Some("from-b".to_owned())
        );
        assert_eq!(
            std::fs::read_to_string(dir_b.join("marker.txt")).ok(),
            Some("from-a".to_owned())
        );

        let missing = root.join("missing");
        assert!(WindowsBackend::atomic_swap_directories(&dir_a, &missing).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn windows_capabilities_use_os_keyring_secret_policy() {
        let caps = WindowsBackend::detect_capabilities();
        assert_eq!(
            caps.secret_store_policy,
            clipboardx_model::SecretStorePolicy::OsKeyring
        );
        assert!(caps.supports_trusted_vault_keyring());
        assert!(caps.capture_protection_supported);
        assert!(caps.strict_os_foreground_focus);
        assert!(!caps.remember_window_on_launch);
        assert!(!caps.primary_modifier_is_command);
        assert!(!caps.uses_native_tray_menu);
        assert!(caps.prefer_semibold_for_ui_bold);
        assert!(!WindowsBackend::has_deferred_word_link_object());
    }

    #[test]
    fn open_external_url_and_reveal_file_reject_invalid_inputs() {
        assert!(WindowsBackend::open_external_url("file:///C:/Windows/win.ini").is_err());
        assert!(WindowsBackend::open_external_url("javascript:alert(1)").is_err());
        assert!(WindowsBackend::reveal_file_in_os("   ").is_err());
        assert!(WindowsBackend::reveal_file_in_os(r"Z:\__definitely_missing__\a\b\c.txt").is_err());
    }

    #[test]
    fn win32_utf16le_and_utf8_decoders_stop_at_first_nul_and_preserve_raw_bytes() {
        // Normal UTF-16LE text followed by trailing garbage past the first NUL terminator.
        let mut buf: Vec<u8> = "你好Hi".encode_utf16().flat_map(u16::to_le_bytes).collect();
        buf.extend_from_slice(&[0x00, 0x00, b'X', 0x00, b'Y', 0x00, 0xFF]);
        let (raw_le, text) = decode_win32_utf16le_nul_terminated(&buf);
        assert_eq!(text, "你好Hi");
        assert_eq!(raw_le.len(), "你好Hi".encode_utf16().count() * 2);

        // Simulated CF_LOCALE (zh-CN = 0x0804) misread as UTF-16LE preserves exact raw bytes.
        let (lcid_raw, lcid_text) = decode_win32_utf16le_nul_terminated(&[0x04, 0x08, 0x00, 0x00]);
        assert_eq!(lcid_raw, vec![0x04, 0x08]);
        assert_eq!(lcid_text, "\u{0804}");

        // UTF-8 decoder truncates cleanly at the first NUL byte.
        assert_eq!(
            decode_win32_nul_terminated_utf8(b"Version:0.9\r\n<html>ok</html>\0TRAILING"),
            "Version:0.9\r\n<html>ok</html>"
        );
    }
}
