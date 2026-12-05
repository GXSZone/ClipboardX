#![allow(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

//! Linux: session capability classification, Secret Service / `0o600` protected fallback keyring,
//! D-Bus `PrepareForSleep` power-resume notifications, native OCR availability probe,
//! `$APPIMAGE` / writable binary atomic replacement with rollback, and native desktop dialogs.

pub mod capabilities;
pub mod power;
pub mod secret;
pub mod sys_ops;
pub mod updater_swap;

use std::io;
use std::path::Path;
use std::sync::Arc;

use cbx_model::{
    NativeOcrAvailability, OcrError, PlatformCapabilities, PlatformError, SecretStorePolicy,
    SelfUpdateStrategy, UpdateApplyResult, UpdaterError,
};
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard, SystemPlatformBackend};
use zeroize::Zeroizing;

pub use capabilities::detect_linux_session_capabilities;

/// Linux system security, power, native OCR probe, and binary/AppImage updater backend.
#[derive(Debug, Default)]
pub struct LinuxSystemBackend;

impl LinuxSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl SystemPlatformBackend for LinuxSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        capabilities::detect_linux_session_capabilities()
    }

    fn probe_secret_policy(&self) -> SecretStorePolicy {
        capabilities::linux_secret_store_policy(capabilities::probe_dbus_secret_service_bus())
    }

    fn read_keyring_secret(
        &self,
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, PlatformError> {
        secret::read_keyring_secret(service, account)
    }

    fn write_keyring_secret(
        &self,
        service: &str,
        account: &str,
        secret_bytes: &[u8],
    ) -> Result<(), PlatformError> {
        secret::write_keyring_secret(service, account, secret_bytes)
    }

    fn delete_keyring_secret(&self, service: &str, account: &str) -> Result<(), PlatformError> {
        secret::delete_keyring_secret(service, account)
    }

    fn subscribe_power_events(
        &self,
        callback: PowerEventCallback,
    ) -> Result<PowerSubscriptionGuard, PlatformError> {
        power::subscribe_power_events(callback)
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

    fn detect_update_strategy(&self, current_exe: &Path) -> SelfUpdateStrategy {
        updater_swap::detect_update_strategy(current_exe)
    }

    fn apply_verified_update(
        &self,
        staged_artifact: &Path,
        current_exe: &Path,
        release_url: &str,
    ) -> Result<UpdateApplyResult, UpdaterError> {
        updater_swap::apply_verified_update(staged_artifact, current_exe, release_url)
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
        sys_ops::show_native_confirm_dialog(title, message, confirm_label)
    }

    fn show_fatal_startup_dialog(&self, title: &str, body: &str, log_dir: &Path) {
        sys_ops::show_fatal_startup_dialog(title, body, log_dir);
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        sys_ops::open_external_url(url)
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        sys_ops::reveal_file_in_os(raw_path)
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        sys_ops::local_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {
        sys_ops::trim_process_working_set();
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use cbx_model::{ClipboardWatchMode, DisplaySession, PowerEvent};

    use super::*;
    use crate::capabilities::{classify_linux_capabilities, has_dbus_secret_service_bus_with};
    use crate::power::DbusPowerLineParser;
    use crate::secret::{
        delete_fallback_secret_in, read_fallback_secret_in, write_fallback_secret_in,
    };
    use crate::sys_ops::{is_http_url, parse_utc_offset_z};
    use crate::updater_swap::{
        apply_atomic_binary_replacement, cleanup_stale_backup, detect_linux_strategy,
        swap_directories_with_rollback,
    };

    #[test]
    fn classifies_x11_xwayland_pure_wayland_and_dbus_secret_service() {
        let x11_full = classify_linux_capabilities(false, false, true, true, true);
        assert_eq!(x11_full.session, DisplaySession::LinuxX11);
        assert!(x11_full.auto_paste);
        assert_eq!(x11_full.secret_store_policy, SecretStorePolicy::OsKeyring);

        let x11_no_xtst = classify_linux_capabilities(false, false, true, false, false);
        assert!(!x11_no_xtst.auto_paste);
        assert_eq!(
            x11_no_xtst.secret_store_policy,
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );

        let xwayland = classify_linux_capabilities(true, true, true, true, true);
        assert_eq!(xwayland.session, DisplaySession::LinuxWaylandWithXWayland);
        assert!(!xwayland.auto_paste);
        assert_eq!(
            xwayland.clipboard_watch_mode,
            ClipboardWatchMode::WaylandDataControlEventStream
        );

        let headless_wl = classify_linux_capabilities(true, false, false, false, false);
        assert_eq!(
            headless_wl.clipboard_watch_mode,
            ClipboardWatchMode::Unavailable
        );

        let valid_bus = Path::new("/run/user/1000/bus");
        assert!(has_dbus_secret_service_bus_with(
            Some("unix:path=/run/user/1000/bus,guid=1234"),
            None,
            |p| p == valid_bus,
        ));
        assert!(has_dbus_secret_service_bus_with(
            Some("unix:abstract=/tmp/dbus-xyz"),
            None,
            |_| false,
        ));
        assert!(has_dbus_secret_service_bus_with(
            None,
            Some("/run/user/1000"),
            |p| p == valid_bus,
        ));
        assert!(!has_dbus_secret_service_bus_with(None, None, |_| true));
    }

    #[test]
    fn fallback_secret_store_roundtrips_and_deletes_cleanly() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "cbx-linux-secret-test-{}-{nanos}",
            std::process::id()
        ));
        assert!(matches!(
            read_fallback_secret_in(&dir, "ClipboardX", "master"),
            Ok(None)
        ));
        assert!(write_fallback_secret_in(&dir, "ClipboardX", "master", b"top-secret-32").is_ok());
        let loaded = read_fallback_secret_in(&dir, "ClipboardX", "master");
        assert_eq!(
            loaded.ok().flatten().as_deref().map(Vec::as_slice),
            Some(b"top-secret-32".as_slice())
        );
        assert!(delete_fallback_secret_in(&dir, "ClipboardX", "master").is_ok());
        assert!(matches!(
            read_fallback_secret_in(&dir, "ClipboardX", "master"),
            Ok(None)
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn updater_strategy_atomic_binary_replacement_and_directory_swap_work_end_to_end() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!(
            "cbx-linux-updater-test-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&root);

        let appimage = root.join("ClipboardX.AppImage");
        let exe = root.join("clipboardx-app");
        let staged = root.join("staged-bin");
        assert!(fs::write(&appimage, b"ai").is_ok());
        assert!(fs::write(&exe, b"old-bin").is_ok());
        assert!(fs::write(&staged, b"new-bin").is_ok());

        assert_eq!(
            detect_linux_strategy(&exe, true, None, None, Some(&appimage)),
            SelfUpdateStrategy::ExternalManual
        );
        assert_eq!(
            detect_linux_strategy(
                &exe,
                false,
                None,
                Some(OsStr::new("/snap/cbx")),
                Some(&appimage)
            ),
            SelfUpdateStrategy::ExternalManual
        );
        assert_eq!(
            detect_linux_strategy(&exe, false, None, None, Some(&appimage)),
            SelfUpdateStrategy::LinuxAppImageSwap
        );
        assert_eq!(
            detect_linux_strategy(&exe, false, None, None, None),
            SelfUpdateStrategy::AtomicBinarySwap
        );

        let backup = apply_atomic_binary_replacement(&staged, &exe);
        assert!(backup.is_ok());
        assert_eq!(fs::read(&exe).ok().as_deref(), Some(b"new-bin".as_slice()));
        cleanup_stale_backup(&exe);
        assert!(backup.ok().is_some_and(|b| !b.exists()));

        let dir_a = root.join("a");
        let dir_b = root.join("b");
        assert!(fs::create_dir_all(&dir_a).is_ok());
        assert!(fs::create_dir_all(&dir_b).is_ok());
        assert!(fs::write(dir_a.join("tag"), b"A").is_ok());
        assert!(fs::write(dir_b.join("tag"), b"B").is_ok());
        assert!(swap_directories_with_rollback(&dir_a, &dir_b).is_ok());
        assert_eq!(
            fs::read(dir_a.join("tag")).ok().as_deref(),
            Some(b"B".as_slice())
        );
        assert_eq!(
            fs::read(dir_b.join("tag")).ok().as_deref(),
            Some(b"A".as_slice())
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dbus_power_parser_url_guard_timezone_and_ocr_fallback_behave_safely() {
        let mut parser = DbusPowerLineParser::new();
        assert_eq!(
            parser.feed_line(
                "signal time=1 interface=org.freedesktop.login1.Manager; member=PrepareForSleep"
            ),
            None
        );
        assert_eq!(parser.feed_line("   boolean true"), None);
        assert_eq!(
            parser.feed_line(
                "signal time=2 interface=org.freedesktop.login1.Manager; member=PrepareForSleep"
            ),
            None
        );
        assert_eq!(
            parser.feed_line("   boolean false"),
            Some(PowerEvent::SystemResumed)
        );
        assert_eq!(
            parser.feed_line("signal interface=org.freedesktop.ScreenSaver; member=ActiveChanged"),
            None
        );
        assert_eq!(
            parser.feed_line("   boolean false"),
            Some(PowerEvent::SessionUnlocked)
        );

        assert!(is_http_url("https://github.com/GXSZone/ClipboardX"));
        assert!(!is_http_url("javascript:alert(1)"));
        assert!(!is_http_url("file:///etc/passwd"));
        assert_eq!(parse_utc_offset_z("+0800\n"), 8 * 3600);
        assert_eq!(parse_utc_offset_z("-0530"), -(5 * 3600 + 30 * 60));

        let backend = LinuxSystemBackend::new();
        assert!(matches!(
            backend.probe_native_ocr(),
            NativeOcrAvailability::Unsupported { .. }
        ));
        assert!(matches!(
            backend.run_native_ocr_png(&[1, 2, 3], None),
            Err(OcrError::Unavailable(_))
        ));
    }
}
