#![allow(unsafe_code)]

//! Windows L2 micro-crate (`PL-08`): Win32 Credential Manager Fail-Closed keyring,
//! independent `WM_POWERBROADCAST` sleep-resume notifications, WinRT native OCR,
//! Windows `.exe/.old` atomic self-update swap, native dialogs, and shell openers.

mod native_ocr;
mod power;
mod updater_swap;

use std::io;
use std::path::Path;

use cbx_model::{
    NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError, SecretStorePolicy,
    SelfUpdateStrategy, UpdateApplyResult, UpdaterError,
};
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard, SystemPlatformBackend};
use zeroize::Zeroizing;

/// Windows system security, power, native OCR, and updater replacement backend.
#[derive(Debug, Default)]
pub struct WinSystemBackend;

impl WinSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(windows)]
mod win_sys {
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::Path;

    use cbx_model::PlatformError;
    use keyring::Entry;
    use windows::Win32::System::Memory::{
        SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{
        IDOK, MB_ICONERROR, MB_ICONWARNING, MB_OK, MB_OKCANCEL, MB_SETFOREGROUND,
        MESSAGEBOX_RESULT, MessageBoxW,
    };
    use windows::core::PCWSTR;
    use zeroize::Zeroizing;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn encode_utf16_nul(text: &str) -> Vec<u16> {
        text.encode_utf16()
            .filter(|&u| u != 0)
            .chain(std::iter::once(0))
            .collect()
    }

    pub fn read_keyring(
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        let entry = Entry::new(service, account)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))?;
        match entry.get_secret() {
            Ok(bytes) => Ok(Some(Zeroizing::new(bytes))),
            Err(keyring::Error::NoEntry) => Ok(None),
            // Fail-Closed: any I/O, permission, or corruption error MUST return Err.
            Err(err) => Err(PlatformError::KeyringUnavailable(err.to_string())),
        }
    }

    pub fn write_keyring(service: &str, account: &str, secret: &[u8]) -> Result<(), PlatformError> {
        let entry = Entry::new(service, account)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))?;
        entry
            .set_secret(secret)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))
    }

    pub fn delete_keyring(service: &str, account: &str) -> Result<(), PlatformError> {
        let entry = Entry::new(service, account)
            .map_err(|e| PlatformError::KeyringUnavailable(e.to_string()))?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(PlatformError::KeyringUnavailable(e.to_string())),
        }
    }

    pub fn show_confirm(title: &str, message: &str, confirm_label: &str) -> io::Result<bool> {
        let body = if confirm_label.trim().is_empty() {
            message.to_owned()
        } else {
            format!("{message}\n\n[OK = {}]", confirm_label.trim())
        };
        let title_w = encode_utf16_nul(title);
        let body_w = encode_utf16_nul(&body);
        // SAFETY: Valid NUL-terminated UTF-16 strings alive across synchronous `MessageBoxW`.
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

    pub fn show_fatal(title: &str, body: &str, log_dir: &Path) {
        let full = format!("{body}\n\nLogs: {}", log_dir.display());
        let title_w = encode_utf16_nul(title);
        let body_w = encode_utf16_nul(&full);
        // SAFETY: Valid NUL-terminated UTF-16 strings alive across synchronous `MessageBoxW`.
        let _ = unsafe {
            MessageBoxW(
                None,
                PCWSTR(body_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            )
        };
    }

    pub fn open_url(url: &str) -> Result<(), PlatformError> {
        let trimmed = url.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !(lower.starts_with("https://") || lower.starts_with("http://")) {
            return Err(PlatformError::Unsupported(
                "only http/https URLs are permitted".to_owned(),
            ));
        }
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| PlatformError::Unsupported(format!("open browser failed: {e}")))?;
        Ok(())
    }

    pub fn reveal_file(raw_path: &str) -> Result<(), PlatformError> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::Unsupported("empty path".to_owned()));
        }
        let target = Path::new(trimmed);
        if !target.exists() {
            if let Some(parent) = target.parent().filter(|p| p.exists()) {
                std::process::Command::new("explorer.exe")
                    .arg(parent)
                    .spawn()
                    .map_err(|e| PlatformError::Unsupported(e.to_string()))?;
                return Ok(());
            }
            return Err(PlatformError::Unsupported("path does not exist".to_owned()));
        }
        if target.is_dir() {
            std::process::Command::new("explorer.exe")
                .arg(target)
                .spawn()
                .map_err(|e| PlatformError::Unsupported(e.to_string()))?;
            return Ok(());
        }
        let normalized = trimmed.replace('/', "\\");
        std::process::Command::new("explorer.exe")
            .arg(format!("/select,{normalized}"))
            .spawn()
            .map_err(|e| PlatformError::Unsupported(e.to_string()))?;
        Ok(())
    }

    pub fn local_utc_offset_seconds() -> i32 {
        let mut tzi = TIME_ZONE_INFORMATION::default();
        // SAFETY: Writes local timezone information into stack `TIME_ZONE_INFORMATION`.
        let mode = unsafe { GetTimeZoneInformation(&mut tzi) };
        if mode == u32::MAX {
            return 0;
        }
        let bias = match mode {
            1 => tzi.Bias + tzi.StandardBias,
            2 => tzi.Bias + tzi.DaylightBias,
            _ => tzi.Bias,
        };
        -bias.saturating_mul(60)
    }

    pub fn trim_working_set() {
        // SAFETY: Documented Win32 call with `usize::MAX` bounds to trim idle pages.
        unsafe {
            let _ = SetProcessWorkingSetSizeEx(
                GetCurrentProcess(),
                usize::MAX,
                usize::MAX,
                SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
            );
        }
    }
}

#[cfg(not(windows))]
mod win_sys {
    use std::io;
    use std::path::Path;

    use cbx_model::PlatformError;
    use zeroize::Zeroizing;

    pub fn read_keyring(_: &str, _: &str) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn write_keyring(_: &str, _: &str, _: &[u8]) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn delete_keyring(_: &str, _: &str) -> Result<(), PlatformError> {
        Ok(())
    }
    pub fn show_confirm(_: &str, _: &str, _: &str) -> io::Result<bool> {
        Ok(false)
    }
    pub fn show_fatal(_: &str, _: &str, _: &Path) {}
    pub fn open_url(_: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn reveal_file(_: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Windows".to_owned()))
    }
    pub fn local_utc_offset_seconds() -> i32 {
        0
    }
    pub fn trim_working_set() {}
}

impl SystemPlatformBackend for WinSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities::windows_desktop()
    }

    fn probe_secret_policy(&self) -> SecretStorePolicy {
        SecretStorePolicy::OsKeyring
    }

    fn read_keyring_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        win_sys::read_keyring(service, account)
    }

    fn write_keyring_secret(
        &self,
        service: &str,
        account: &str,
        secret: &[u8],
    ) -> Result<(), PlatformError> {
        win_sys::write_keyring(service, account, secret)
    }

    fn delete_keyring_secret(&self, service: &str, account: &str) -> Result<(), PlatformError> {
        win_sys::delete_keyring(service, account)
    }

    fn subscribe_power_events(
        &self,
        callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        power::subscribe(callback)
    }

    fn probe_native_ocr(&self) -> NativeOcrAvailability {
        native_ocr::probe()
    }

    fn run_native_ocr_png(
        &self,
        png_bytes: &[u8],
        lang_hint: Option<&str>,
    ) -> Result<String, OcrError> {
        native_ocr::recognize_png(png_bytes, lang_hint)
    }

    fn detect_update_strategy(&self, current_exe: &Path) -> SelfUpdateStrategy {
        updater_swap::detect_strategy(current_exe)
    }

    fn apply_verified_update(
        &self,
        staged_artifact: &Path,
        current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        updater_swap::apply_swap(staged_artifact, current_exe, release_url)
    }

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        updater_swap::atomic_swap_directories(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        win_sys::show_confirm(title, message, confirm_label)
    }

    fn show_fatal_startup_dialog(&self, title: &str, body: &str, log_dir: &Path) {
        win_sys::show_fatal(title, body, log_dir);
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        win_sys::open_url(url)
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        win_sys::reveal_file(raw_path)
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        win_sys::local_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {
        win_sys::trim_working_set();
    }
}
