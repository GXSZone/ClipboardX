#![allow(unsafe_code)]

//! macOS system platform backend: `SecCodeCopySelf` `TeamIdentifier` signing probe,
//! Fail-Closed Keychain secret storage, `NSWorkspace` power-wake notifications,
//! Apple Vision (`VNRecognizeTextRequest`) native OCR, `.app` bundle `renamex_np` atomic
//! self-update transactions with RAII `flock` locking, and native dialogs/shell integration.

mod bundle_updater;
mod dialogs_and_shell;
mod power;
mod security;
mod vision_ocr;

use std::io;
use std::path::Path;

use cbx_model::{
    NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError, SecretStorePolicy,
    SelfUpdateStrategy, UpdateApplyResult, UpdaterError,
};
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard, SystemPlatformBackend};
use zeroize::Zeroizing;

pub use bundle_updater::{
    InstallerLock, STARTUP_CONFIRM_TIMEOUT, StartupState, can_restore_after_launch_failure,
    enclosing_app_bundle, is_app_translocated, is_valid_active_target_name, stage_prefix,
};
pub use dialogs_and_shell::parse_utc_offset_z;
pub use security::classify_macos_secret_store_policy;
pub use vision_ocr::{build_vision_swift_script, parse_existing_toolchain_path};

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
        security::detect_capabilities()
    }

    fn probe_secret_policy(&self) -> SecretStorePolicy {
        security::probe_secret_policy()
    }

    fn read_keyring_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        security::read_keyring_secret(service, account)
    }

    fn write_keyring_secret(
        &self,
        service: &str,
        account: &str,
        secret: &[u8],
    ) -> Result<(), PlatformError> {
        security::write_keyring_secret(service, account, secret)
    }

    fn delete_keyring_secret(&self, service: &str, account: &str) -> Result<(), PlatformError> {
        security::delete_keyring_secret(service, account)
    }

    fn subscribe_power_events(
        &self,
        callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        power::subscribe_power_events(callback)
    }

    fn probe_native_ocr(&self) -> NativeOcrAvailability {
        vision_ocr::probe_native_ocr()
    }

    fn run_native_ocr_png(
        &self,
        png_bytes: &[u8],
        lang_hint: Option<&str>,
    ) -> Result<String, OcrError> {
        vision_ocr::run_native_ocr_png(png_bytes, lang_hint)
    }

    fn detect_update_strategy(&self, current_exe: &Path) -> SelfUpdateStrategy {
        bundle_updater::detect_update_strategy(current_exe)
    }

    fn apply_verified_update(
        &self,
        staged_artifact: &Path,
        current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        bundle_updater::apply_verified_update(staged_artifact, current_exe, release_url)
    }

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        bundle_updater::atomic_swap_directories(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        dialogs_and_shell::show_native_confirm_dialog(title, message, confirm_label)
    }

    fn show_fatal_startup_dialog(&self, title: &str, body: &str, log_dir: &Path) {
        dialogs_and_shell::show_fatal_startup_dialog(title, body, log_dir);
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        dialogs_and_shell::open_external_url(url)
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        dialogs_and_shell::reveal_file_in_os(raw_path)
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        dialogs_and_shell::local_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_system_backend_exposes_consistent_capability_flags() {
        let backend = MacosSystemBackend::new();
        let caps = backend.detect_capabilities();
        assert!(caps.capture_protection_supported);
        assert!(caps.primary_modifier_is_command);
        assert!(caps.remember_window_on_launch);
        assert!(!caps.uses_native_tray_menu);
    }
}
