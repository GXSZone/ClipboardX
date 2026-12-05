#![forbid(unsafe_code)]

//! L1 contract micro-crate (`PL-08`): OS capabilities probe, Fail-Closed keyring & signing policy,
//! power-resume notifications, native OS OCR bridge, OS-specific atomic update swap/rollback,
//! native dialogs, working-set trim, and external URL/file opening.

use std::io;
use std::path::Path;

use cbx_model::{
    NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError, PowerEvent,
    SecretStorePolicy, SelfUpdateStrategy, UpdateApplyResult, UpdaterError,
};
use zeroize::Zeroizing;

/// Callback invoked whenever the OS resumes from sleep/hibernation or unlocks the session.
pub type PowerEventCallback = Box<dyn Fn(PowerEvent) + Send + Sync>;

/// RAII handle cancelling the OS power-notification listener on drop.
pub struct PowerSubscriptionGuard {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl PowerSubscriptionGuard {
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn noop() -> Self {
        Self { on_drop: None }
    }
}

impl Drop for PowerSubscriptionGuard {
    fn drop(&mut self) {
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

/// Single-responsibility OS backend contract for system security, power, native OCR & updater swap.
pub trait SystemPlatformBackend: Send + Sync {
    /// Probes live OS session capabilities (including signing / SecretStorePolicy & Accessibility).
    fn detect_capabilities(&self) -> PlatformCapabilities;

    /// Probes the credential storage policy for this installation (e.g. macOS TeamIdentifier vs ad-hoc).
    fn probe_secret_policy(&self) -> SecretStorePolicy;

    /// Reads an OS keyring entry strictly Fail-Closed:
    /// `Ok(None)` means definitively absent; any I/O/permission error MUST return `Err`.
    fn read_keyring_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError>;

    /// Writes or deletes an OS keyring entry.
    fn write_keyring_secret(
        &self,
        service: &str,
        account: &str,
        secret: &[u8],
    ) -> Result<(), PlatformError>;
    fn delete_keyring_secret(&self, service: &str, account: &str) -> Result<(), PlatformError>;

    /// Subscribes to OS sleep/wake & session unlock broadcasts (decoupled from keyboard hooks).
    fn subscribe_power_events(
        &self,
        callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError>;

    /// Probes native OS OCR availability once in background (must never block UI rendering).
    fn probe_native_ocr(&self) -> NativeOcrAvailability;

    /// Executes OS-native OCR on PNG bytes (Windows runs via isolated helper subprocess).
    fn run_native_ocr_png(
        &self,
        png_bytes: &[u8],
        lang_hint: Option<&str>,
    ) -> Result<String, OcrError>;

    /// Detects the active self-update installation strategy for `current_exe`.
    fn detect_update_strategy(&self, current_exe: &Path) -> SelfUpdateStrategy;

    /// Applies an already Ed25519 + SHA-256 verified update artifact using OS-native atomic swap.
    fn apply_verified_update(
        &self,
        staged_artifact: &Path,
        current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError>;

    /// Atomically exchanges two directories on the same filesystem/volume.
    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()>;

    /// Displays a blocking OS-native confirmation dialog (e.g. quick-clear confirmation).
    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool>;

    /// Displays a fatal startup error dialog including the log directory path.
    fn show_fatal_startup_dialog(&self, title: &str, body: &str, log_dir: &Path);

    /// Opens an `http://` or `https://` URL in the default browser.
    fn open_external_url(&self, url: &str) -> Result<(), PlatformError>;

    /// Reveals or selects a local file/directory in the OS file manager.
    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError>;

    /// Returns the local UTC offset in seconds (e.g. `+28800` for UTC+8).
    fn local_utc_offset_seconds(&self) -> i32;

    /// Hints the OS to trim idle process working-set pages during deep standby.
    fn trim_process_working_set(&self);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_subscription_guard_noop_is_safe() {
        let guard = PowerSubscriptionGuard::noop();
        drop(guard);
    }
}
