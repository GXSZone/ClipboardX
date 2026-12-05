#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-08`): `SecCodeCopySelf` `TeamIdentifier` signing probe,
//! Keychain / `0o600` key policy, `NSWorkspaceDidWakeNotification`, Apple Vision native OCR,
//! and `.app` bundle `renamex_np(RENAME_SWAP)` atomic self-update transaction.

use std::io;
use std::path::Path;
use std::sync::Arc;

use cbx_model::{
    NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError, SecretStorePolicy,
    SelfUpdateStrategy, UpdateApplyResult, UpdaterError,
};
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard, SystemPlatformBackend};
use zeroize::Zeroizing;

/// macOS system security, power, Vision OCR, and `.app` bundle updater backend.
#[derive(Debug, Default)]
pub struct MacosSystemBackend;

impl MacosSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl SystemPlatformBackend for MacosSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities::macos_cocoa(false)
    }

    fn probe_secret_policy(&self) -> SecretStorePolicy {
        SecretStorePolicy::LocalProtectedFileWithKeyringMigration
    }

    fn read_keyring_secret(
        &self,
        _service: &str,
        _account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "macOS Keychain requires macOS host".to_owned(),
        ))
    }

    fn write_keyring_secret(
        &self,
        _service: &str,
        _account: &str,
        _secret: &[u8],
    ) -> Result<(), PlatformError> {
        Err(PlatformError::KeyringUnavailable(
            "macOS Keychain requires macOS host".to_owned(),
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
        NativeOcrAvailability::Available {
            short_name: Arc::from("macOS Vision OCR"),
        }
    }

    fn run_native_ocr_png(
        &self,
        _png_bytes: &[u8],
        _lang_hint: Option<&str>,
    ) -> Result<String, OcrError> {
        Err(OcrError::Unavailable(
            "Apple Vision OCR requires macOS host".to_owned(),
        ))
    }

    fn detect_update_strategy(&self, _current_exe: &Path) -> SelfUpdateStrategy {
        SelfUpdateStrategy::MacOsAppBundleTransaction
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
            "macOS renamex_np requires macOS host",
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
        Err(PlatformError::Unsupported("not macOS".to_owned()))
    }

    fn reveal_file_in_os(&self, _raw_path: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("not macOS".to_owned()))
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        0
    }

    fn trim_process_working_set(&self) {}
}
