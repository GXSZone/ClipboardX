#![allow(unsafe_code)]

//! Windows system capability detection, local UTC timezone queries, standby working-set trimming,
//! rollback-safe directory swaps, native `MessageBoxW` confirmation alerts, `ShellExecuteW`
//! browser opening, Explorer file reveal, background child flag configuration, and WinRT OCR.

mod ocr;

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_model::{OcrProvider, PlatformCapabilities, PlatformError};
use cbx_plat_system::{SystemBackend, validate_external_http_url, validate_reveal_path};

pub use ocr::WindowsNativeOcrProvider;

/// Windows native implementation of [`SystemBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinSystemBackend;

impl WinSystemBackend {
    pub const fn new() -> Self {
        Self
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

#[cfg(target_os = "windows")]
mod win_impl {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::Path;
    use std::process::Command;

    use super::{validate_external_http_url, validate_reveal_path};
    use cbx_model::PlatformError;
    use windows::Win32::System::Memory::{
        SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        IDOK, MB_ICONWARNING, MB_OKCANCEL, MB_SETFOREGROUND, MESSAGEBOX_RESULT, MessageBoxW,
    };
    use windows::core::PCWSTR;

    pub(super) const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const SW_SHOWNORMAL_CMD: i32 = 1;

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32EmptyWorkingSet(h_process: *mut c_void) -> i32;
    }

    fn encode_utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16()
            .filter(|&unit| unit != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn local_utc_offset_seconds() -> i32 {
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

    pub(super) fn trim_process_working_set() {
        // SAFETY: `GetCurrentProcess()` returns the pseudo-handle for this process;
        // `K32EmptyWorkingSet` and `SetProcessWorkingSetSizeEx(..., -1, -1, 0)` cooperatively
        // trim idle working-set pages without affecting active virtual allocations.
        unsafe {
            let proc = GetCurrentProcess();
            let _ = K32EmptyWorkingSet(proc.0);
            let _ = SetProcessWorkingSetSizeEx(
                proc,
                usize::MAX,
                usize::MAX,
                SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
            );
        }
    }

    pub(super) fn show_native_confirm_dialog(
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

    pub(super) fn open_external_url(url: &str) -> Result<(), PlatformError> {
        let validated = validate_external_http_url(url)?;
        let open_w = encode_utf16_nul("open");
        let url_w = encode_utf16_nul(validated);

        // SAFETY: `open_w` and `url_w` are NUL-terminated UTF-16 buffers alive across the
        // `ShellExecuteW` call, and `validated` is strictly constrained to `http(s)://`.
        let status = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                open_w.as_ptr(),
                url_w.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL_CMD,
            )
        };
        if status > 32 {
            Ok(())
        } else {
            Err(PlatformError::Unsupported(format!(
                "ShellExecuteW failed to open browser (code {status})"
            )))
        }
    }

    fn open_directory_in_explorer(dir: &Path) -> Result<(), PlatformError> {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(dir).creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
        Ok(())
    }

    pub(super) fn reveal_file_in_os(raw_path: &str) -> Result<(), PlatformError> {
        let trimmed = validate_reveal_path(raw_path)?;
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
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(format!("/select,{normalized}"))
            .creation_flags(CREATE_NO_WINDOW);
        cmd.spawn()
            .map_err(|err| PlatformError::Unsupported(format!("reveal file failed: {err}")))?;
        Ok(())
    }

    pub(super) fn configure_background_child_command(cmd: &mut Command) {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

#[cfg(target_os = "windows")]
impl SystemBackend for WinSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities::windows_desktop()
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        win_impl::local_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {
        win_impl::trim_process_working_set();
    }

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        atomic_swap_directories_impl(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        win_impl::show_native_confirm_dialog(title, message, confirm_label)
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        win_impl::open_external_url(url)
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        win_impl::reveal_file_in_os(raw_path)
    }

    fn native_ocr_provider(&self) -> Arc<dyn OcrProvider> {
        Arc::new(WindowsNativeOcrProvider::new())
    }

    fn configure_background_child_command(&self, cmd: &mut Command) {
        win_impl::configure_background_child_command(cmd);
    }
}

#[cfg(not(target_os = "windows"))]
impl SystemBackend for WinSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities::windows_desktop()
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        0
    }

    fn trim_process_working_set(&self) {}

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        atomic_swap_directories_impl(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        _title: &str,
        _message: &str,
        _confirm_label: &str,
    ) -> io::Result<bool> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Windows native dialog is unavailable on non-Windows targets",
        ))
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        let _ = validate_external_http_url(url)?;
        Err(PlatformError::Unsupported(
            "Windows browser launcher is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        let _ = validate_reveal_path(raw_path)?;
        Err(PlatformError::Unsupported(
            "Windows Explorer reveal is unavailable on non-Windows targets".to_owned(),
        ))
    }

    fn native_ocr_provider(&self) -> Arc<dyn OcrProvider> {
        Arc::new(WindowsNativeOcrProvider::new())
    }

    fn configure_background_child_command(&self, _cmd: &mut Command) {}
}

#[cfg(test)]
mod tests {
    use cbx_model::SecretStorePolicy;

    use super::*;

    #[test]
    fn windows_capabilities_and_url_reveal_validation_behave_accurately() {
        let backend = WinSystemBackend::new();
        let caps = backend.detect_capabilities();
        assert_eq!(caps.secret_store_policy, SecretStorePolicy::OsKeyring);
        assert!(caps.supports_trusted_vault_keyring());
        assert!(caps.capture_protection_supported);
        assert!(caps.strict_os_foreground_focus);
        assert!(!caps.remember_window_on_launch);
        assert!(!caps.primary_modifier_is_command);
        assert!(!caps.uses_native_tray_menu);
        assert!(caps.prefer_semibold_for_ui_bold);
        assert!(!backend.is_secure_event_input_enabled());

        let offset = backend.local_utc_offset_seconds();
        assert!((-14 * 3600..=14 * 3600).contains(&offset));

        assert!(
            backend
                .open_external_url("file:///C:/Windows/win.ini")
                .is_err()
        );
        assert!(backend.open_external_url("javascript:alert(1)").is_err());
        assert!(backend.reveal_file_in_os("   ").is_err());
        assert!(
            backend
                .reveal_file_in_os(r"Z:\__definitely_missing__\a\b\c.txt")
                .is_err()
        );
    }

    #[test]
    fn atomic_swap_directories_exchanges_contents_and_rejects_missing_dirs() {
        let backend = WinSystemBackend::new();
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

        let swap_res = backend.atomic_swap_directories(&dir_a, &dir_b);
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
        assert!(backend.atomic_swap_directories(&dir_a, &missing).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn background_child_command_and_working_set_trim_execute_cleanly() {
        let backend = WinSystemBackend::new();
        backend.trim_process_working_set();

        let mut cmd = Command::new("cmd.exe");
        backend.configure_background_child_command(&mut cmd);
        let ocr = backend.native_ocr_provider();
        assert_eq!(ocr.id(), "native.windows.winrt");
    }
}
