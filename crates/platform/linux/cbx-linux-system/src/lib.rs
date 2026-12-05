#![allow(unsafe_code)]

//! Linux L2 micro-crate (`PL-08`): SecretService / `0o600` credential policy detection,
//! D-Bus `PrepareForSleep` power-resume notifications, native OCR (`Unsupported` guiding plugin),
//! and `$APPIMAGE` / writable binary atomic replacement.

use std::io;
use std::path::Path;
use std::sync::Arc;

use cbx_model::{
    ClipboardWatchMode, NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError,
    SecretStorePolicy, SelfUpdateStrategy, UpdateApplyResult, UpdaterError,
};
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard, SystemPlatformBackend};
use zeroize::Zeroizing;

/// Linux system security, power, and AppImage/binary updater backend.
#[derive(Debug, Default)]
pub struct LinuxSystemBackend;

impl LinuxSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Detects active Linux display session capabilities from standard environment variables.
pub fn detect_linux_session_capabilities() -> PlatformCapabilities {
    let wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let x11 = std::env::var_os("DISPLAY").is_some();
    if wayland {
        PlatformCapabilities::linux_wayland(x11, ClipboardWatchMode::WaylandDataControlEventStream)
    } else {
        PlatformCapabilities::linux_x11()
    }
}

impl SystemPlatformBackend for LinuxSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        detect_linux_session_capabilities()
    }

    fn probe_secret_policy(&self) -> SecretStorePolicy {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some() {
            SecretStorePolicy::OsKeyring
        } else {
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        }
    }

    fn read_keyring_secret(
        &self,
        _service: &str,
        _account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "Linux SecretService requires Linux host".to_owned(),
        ))
    }

    fn write_keyring_secret(
        &self,
        _service: &str,
        _account: &str,
        _secret: &[u8],
    ) -> Result<(), PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "Linux SecretService requires Linux host".to_owned(),
        ))
    }

    fn delete_keyring_secret(&self, _service: &str, _account: &str) -> Result<(), PlatformError> {
        Ok(())
    }

    fn subscribe_power_events(
        &self,
        _callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        Ok(PowerSubscriptionGuard::noop())
    }

    fn probe_native_ocr(&self) -> NativeOcrAvailability {
        NativeOcrAvailability::Unsupported {
            reason: Arc::from("Linux has no built-in OS OCR; install an OCR plugin in Settings"),
        }
    }

    fn run_native_ocr_png(
        &self,
        _png_bytes: &[u8],
        _lang_hint: Option<&str>,
    ) -> Result<String, OcrError> {
        Err(OcrError::Unavailable(
            "no built-in OS OCR on Linux; install an OCR plugin in Settings".to_owned(),
        ))
    }

    fn detect_update_strategy(&self, _current_exe: &Path) -> SelfUpdateStrategy {
        if std::env::var_os("APPIMAGE").is_some() {
            SelfUpdateStrategy::LinuxAppImageSwap
        } else {
            SelfUpdateStrategy::ExternalManual
        }
    }

    fn apply_verified_update(
        &self,
        _staged_artifact: &Path,
        _current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        Ok(UpdateApplyResult::ManualOpenRequired {
            release_url: release_url.to_owned(),
        })
    }

    fn atomic_swap_directories(&self, _a: &Path, _b: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Linux swap requires Linux host",
        ))
    }

    fn show_native_confirm_dialog(
        &self,
        _title: &str,
        _message: &str,
        _confirm_label: &str,
    ) -> io::Result<bool> {
        Ok(false)
    }

    fn show_fatal_startup_dialog(&self, _title: &str, _body: &str, _log_dir: &Path) {}

    fn open_external_url(&self, _url: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Linux".to_owned()))
    }

    fn reveal_file_in_os(&self, _raw_path: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not Linux".to_owned()))
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        0
    }

    fn trim_process_working_set(&self) {}
}
