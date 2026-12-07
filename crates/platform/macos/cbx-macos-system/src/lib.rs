#![allow(unsafe_code)]

//! macOS system capabilities, fail-closed code-signing `TeamIdentifier` credential policy probe,
//! Carbon Secure Event Input detection, Darwin `renamex_np(RENAME_SWAP)` atomic directory swap
//! with rollback fallback, native confirm dialogs, Finder/browser shell integration, and
//! built-in macOS Vision OCR (`SystemBackend`).

mod native_ocr;
#[cfg(target_os = "macos")]
mod objc_ffi;

use std::io;
use std::path::Path;
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::OnceLock;

use cbx_model::{OcrProvider, PlatformCapabilities, PlatformError, SecretStorePolicy};
use cbx_plat_system::{
    SystemBackend, query_unix_utc_offset_seconds, swap_directories_with_rollback,
    validate_external_http_url, validate_reveal_path,
};

pub use native_ocr::MacosNativeOcrProvider;

/// Darwin `renamex_np` flag (`RENAME_SWAP`) performing an atomic kernel-level directory swap.
pub const DARWIN_RENAME_SWAP: u32 = 0x0000_0002;

const DARWIN_EXDEV: i32 = 18;
const DARWIN_EINVAL: i32 = 22;
const DARWIN_ENOTSUP: i32 = 45;
const DARWIN_ENOSYS: i32 = 78;

/// Classifies the macOS secret-store policy from the binary's `TeamIdentifier` (fail-closed).
///
/// Only official Developer ID signed builds with a non-empty `TeamIdentifier` receive
/// [`SecretStorePolicy::OsKeyring`]. Ad-hoc or unsigned builds fall back to
/// [`SecretStorePolicy::LocalProtectedFileWithKeyringMigration`] so `cdhash` changes across
/// releases never trigger repeated macOS Keychain authorization dialogs.
pub fn classify_macos_secret_store_policy(team_identifier: Option<&str>) -> SecretStorePolicy {
    match team_identifier.map(str::trim) {
        Some(id) if !id.is_empty() => SecretStorePolicy::OsKeyring,
        _ => SecretStorePolicy::LocalProtectedFileWithKeyringMigration,
    }
}

/// Returns `true` when a `renamex_np(RENAME_SWAP)` failure errno indicates that the underlying
/// volume or filesystem does not support single-syscall swap and should fall back to
/// [`swap_directories_with_rollback`].
pub const fn should_fallback_from_renamex_np(raw_errno: Option<i32>) -> bool {
    matches!(
        raw_errno,
        Some(DARWIN_EXDEV | DARWIN_EINVAL | DARWIN_ENOTSUP | DARWIN_ENOSYS)
    )
}

#[cfg(target_os = "macos")]
fn detect_macos_secret_store_policy() -> SecretStorePolicy {
    static POLICY: OnceLock<SecretStorePolicy> = OnceLock::new();
    *POLICY.get_or_init(|| {
        let team_id = objc_ffi::query_process_team_identifier();
        let policy = classify_macos_secret_store_policy(team_id.as_deref());
        tracing::debug!(
            has_team_identifier = team_id.is_some(),
            ?policy,
            "resolved macOS secret store policy from code signing identity"
        );
        policy
    })
}

#[cfg(target_os = "macos")]
fn open_directory_in_finder(dir: &Path) -> Result<(), PlatformError> {
    std::process::Command::new("/usr/bin/open")
        .arg(dir)
        .spawn()
        .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
    Ok(())
}

/// macOS system capability, security, shell, and native Vision OCR backend ([`SystemBackend`]).
#[derive(Debug, Default, Clone, Copy)]
pub struct MacosSystemBackend;

impl MacosSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl SystemBackend for MacosSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        #[cfg(target_os = "macos")]
        {
            PlatformCapabilities::macos_cocoa(objc_ffi::is_accessibility_trusted())
                .with_secret_store_policy(detect_macos_secret_store_policy())
        }
        #[cfg(not(target_os = "macos"))]
        {
            tracing::debug!("probing macOS capabilities stub on non-macOS host");
            PlatformCapabilities::macos_cocoa(false)
        }
    }

    fn is_secure_event_input_enabled(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            objc_ffi::is_secure_event_input_active()
        }
        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        query_unix_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {}

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        if a == b {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        {
            match objc_ffi::try_darwin_renamex_swap(a, b) {
                Ok(()) => Ok(()),
                Err(err) if should_fallback_from_renamex_np(err.raw_os_error()) => {
                    tracing::debug!(
                        errno = ?err.raw_os_error(),
                        "renamex_np(RENAME_SWAP) unsupported on volume; falling back to three-way rollback swap"
                    );
                    swap_directories_with_rollback(a, b)
                }
                Err(err) => Err(err),
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            swap_directories_with_rollback(a, b)
        }
    }

    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        #[cfg(target_os = "macos")]
        {
            objc_ffi::show_confirm_dialog(title, message, confirm_label)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (title, message, confirm_label);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cbx-macos-system confirm dialog requires macOS",
            ))
        }
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        let safe_url = validate_external_http_url(url)?;
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("/usr/bin/open")
                .arg(safe_url)
                .spawn()
                .map_err(|err| PlatformError::Unsupported(format!("open browser failed: {err}")))?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = safe_url;
            Err(PlatformError::Unsupported(
                "cbx-macos-system open_external_url requires macOS".to_owned(),
            ))
        }
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        let trimmed = validate_reveal_path(raw_path)?;
        #[cfg(target_os = "macos")]
        {
            let target = Path::new(trimmed);
            if !target.exists() {
                if let Some(parent) = target.parent().filter(|p| p.exists()) {
                    return open_directory_in_finder(parent);
                }
                return Err(PlatformError::Unsupported(
                    "target file or directory does not exist".to_owned(),
                ));
            }
            if target.is_dir() {
                return open_directory_in_finder(target);
            }
            std::process::Command::new("/usr/bin/open")
                .args(["-R", trimmed])
                .spawn()
                .map_err(|err| PlatformError::Unsupported(format!("reveal file failed: {err}")))?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = trimmed;
            Err(PlatformError::Unsupported(
                "cbx-macos-system reveal_file_in_os requires macOS".to_owned(),
            ))
        }
    }

    fn native_ocr_provider(&self) -> Arc<dyn OcrProvider> {
        Arc::new(MacosNativeOcrProvider::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fail_closed_team_identifier_policy_disables_keychain_on_adhoc_builds() {
        assert_eq!(
            classify_macos_secret_store_policy(Some("ABCDE12345")),
            SecretStorePolicy::OsKeyring
        );
        assert_eq!(
            classify_macos_secret_store_policy(Some("  TEAM99  ")),
            SecretStorePolicy::OsKeyring
        );
        assert_eq!(
            classify_macos_secret_store_policy(Some("")),
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );
        assert_eq!(
            classify_macos_secret_store_policy(Some("   ")),
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );
        assert_eq!(
            classify_macos_secret_store_policy(None),
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );

        let adhoc_caps = PlatformCapabilities::macos_cocoa(true)
            .with_secret_store_policy(classify_macos_secret_store_policy(None));
        assert!(!adhoc_caps.supports_trusted_vault_keyring());

        let signed_caps = PlatformCapabilities::macos_cocoa(true)
            .with_secret_store_policy(classify_macos_secret_store_policy(Some("TEAM42")));
        assert!(signed_caps.supports_trusted_vault_keyring());
    }

    #[test]
    fn renamex_fallback_and_shell_validators_enforce_safety_contracts() {
        assert_eq!(DARWIN_RENAME_SWAP, 0x0000_0002);
        assert!(should_fallback_from_renamex_np(Some(DARWIN_EXDEV)));
        assert!(should_fallback_from_renamex_np(Some(DARWIN_EINVAL)));
        assert!(should_fallback_from_renamex_np(Some(DARWIN_ENOTSUP)));
        assert!(should_fallback_from_renamex_np(Some(DARWIN_ENOSYS)));
        assert!(!should_fallback_from_renamex_np(Some(2)));
        assert!(!should_fallback_from_renamex_np(Some(13)));
        assert!(!should_fallback_from_renamex_np(None));

        let backend = MacosSystemBackend::new();
        assert!(backend.open_external_url("javascript:alert(1)").is_err());
        assert!(backend.open_external_url("file:///etc/passwd").is_err());
        assert!(backend.reveal_file_in_os("   ").is_err());
        assert_eq!(backend.native_ocr_provider().id(), "native.macos.vision");
    }
}
