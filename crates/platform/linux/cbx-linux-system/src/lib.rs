#![allow(unsafe_code)]

//! Linux X11 / Wayland [`SystemBackend`] implementation.
//!
//! Performs live session protocol classification (`LinuxX11`, `LinuxWaylandWithXWayland`,
//! `LinuxWaylandPure`), fail-closed D-Bus Secret Service (`org.freedesktop.secrets`) availability
//! and unlock probing, glibc `malloc_trim(0)` working-set reclamation, atomic directory exchange,
//! native `zenity`/`kdialog` confirmation alerts, `xdg-open` URL launching, and D-Bus
//! `org.freedesktop.FileManager1.ShowItems` file reveal with `xdg-open` parent-directory fallback.

#[cfg(target_os = "linux")]
mod x11_ffi;

use std::io;
use std::path::Path;

use cbx_model::{ClipboardWatchMode, PlatformCapabilities, PlatformError, SecretStorePolicy};
use cbx_plat_system::{
    SystemBackend, query_unix_utc_offset_seconds, swap_directories_with_rollback,
    validate_external_http_url, validate_reveal_path,
};

/// Isolated Linux system capability probe, shell integration, and working-set backend.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinuxSystemBackend;

impl LinuxSystemBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Detects whether environment variables indicate a Wayland desktop session.
pub fn is_linux_wayland_env(has_wayland_display: bool, xdg_session_type: Option<&str>) -> bool {
    has_wayland_display
        || xdg_session_type
            .map(|s| s.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

/// Maps verified Linux Secret Service availability to [`SecretStorePolicy`] (fail-closed).
pub const fn linux_secret_store_policy(secret_service_unlocked: bool) -> SecretStorePolicy {
    if secret_service_unlocked {
        SecretStorePolicy::OsKeyring
    } else {
        SecretStorePolicy::LocalProtectedFileWithKeyringMigration
    }
}

/// Verifies whether a D-Bus session bus socket is reachable from `DBUS_SESSION_BUS_ADDRESS`
/// or `$XDG_RUNTIME_DIR/bus`.
pub fn has_dbus_session_bus_with<F>(
    dbus_addr: Option<&str>,
    xdg_runtime_dir: Option<&str>,
    mut path_exists: F,
) -> bool
where
    F: FnMut(&Path) -> bool,
{
    let check_xdg_bus = |xdg: Option<&str>, exists: &mut F| -> bool {
        xdg.map(str::trim)
            .filter(|dir| !dir.is_empty())
            .is_some_and(|dir| exists(&Path::new(dir).join("bus")))
    };

    let trimmed_addr = dbus_addr.map(str::trim).filter(|s| !s.is_empty());
    let Some(addr) = trimmed_addr else {
        return check_xdg_bus(xdg_runtime_dir, &mut path_exists);
    };

    for entry in addr.split(';').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(params) = entry.strip_prefix("unix:") {
            for param in params.split(',') {
                if let Some(sock_path) = param.strip_prefix("path=") {
                    if !sock_path.is_empty() && path_exists(Path::new(sock_path)) {
                        return true;
                    }
                } else if let Some(abstract_name) = param.strip_prefix("abstract=") {
                    if !abstract_name.is_empty() {
                        return true;
                    }
                } else if param == "runtime=yes" && check_xdg_bus(xdg_runtime_dir, &mut path_exists)
                {
                    return true;
                }
            }
        }
    }

    false
}

/// Parses a `dbus-send` `Properties.Get("org.freedesktop.Secret.Collection", "Locked")` reply,
/// returning `true` exclusively when the command succeeded and confirmed `Locked == false`.
pub fn parse_secret_collection_unlocked_reply(exit_ok: bool, stdout: &str) -> bool {
    if !exit_ok {
        return false;
    }
    stdout
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| pair == ["boolean", "false"])
}

/// Parses a `dbus-send` `Properties.Get("org.freedesktop.portal.GlobalShortcuts", "version")` reply,
/// returning `true` exclusively when the portal interface exists and reports `uint32 >= 1`.
pub fn parse_portal_global_shortcuts_version_reply(exit_ok: bool, stdout: &str) -> bool {
    if !exit_ok {
        return false;
    }
    stdout
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| pair[0] == "uint32" && pair[1].parse::<u32>().is_ok_and(|ver| ver >= 1))
}

/// Pure capability classifier distinguishing native X11, Wayland+XWayland, and pure Wayland
/// sessions while applying fail-closed Secret Service policy, Portal GlobalShortcuts availability,
/// and XTest paste availability.
pub const fn classify_linux_capabilities(
    is_wayland: bool,
    has_wayland_display: bool,
    has_x11_bridge: bool,
    has_xtest: bool,
    secret_service_unlocked: bool,
) -> PlatformCapabilities {
    classify_linux_capabilities_with_portal(
        is_wayland,
        has_wayland_display,
        has_x11_bridge,
        has_xtest,
        secret_service_unlocked,
        false,
    )
}

/// Extended Linux capability classifier incorporating XDG Desktop Portal `GlobalShortcuts` state.
pub const fn classify_linux_capabilities_with_portal(
    is_wayland: bool,
    has_wayland_display: bool,
    has_x11_bridge: bool,
    has_xtest: bool,
    secret_service_unlocked: bool,
    portal_global_shortcuts: bool,
) -> PlatformCapabilities {
    let secret_policy = linux_secret_store_policy(secret_service_unlocked);
    if is_wayland {
        let watch_mode = if has_wayland_display {
            ClipboardWatchMode::WaylandDataControlPolling
        } else {
            ClipboardWatchMode::Unavailable
        };
        PlatformCapabilities::linux_wayland(has_x11_bridge, watch_mode)
            .with_secret_store_policy(secret_policy)
            .with_portal_global_shortcuts(portal_global_shortcuts)
    } else {
        let mut caps = PlatformCapabilities::linux_x11().with_secret_store_policy(secret_policy);
        caps.auto_paste = has_x11_bridge && has_xtest;
        caps.foreground_window_capture = has_x11_bridge;
        caps.confidential_marker_probe = has_x11_bridge;
        caps.global_hotkey_supported = has_x11_bridge;
        caps.native_drag_out = has_x11_bridge;
        caps.absolute_screen_coords = has_x11_bridge;
        caps
    }
}

/// Encodes an absolute local path into an RFC 3986 `file://` URI safe for `dbus-send array:string:`
/// (percent-encoding commas, spaces, and non-unreserved bytes so commas never split array items).
pub fn encode_dbus_file_uri(path: &Path) -> Option<String> {
    let raw = path.as_os_str().to_string_lossy();
    if raw.is_empty() {
        return None;
    }
    let normalized = raw.replace('\\', "/");
    let mut uri = String::with_capacity(normalized.len() + 16);
    if normalized.starts_with('/') {
        uri.push_str("file://");
    } else {
        uri.push_str("file:///");
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in normalized.as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            uri.push(char::from(b));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[(b >> 4) as usize]));
            uri.push(char::from(HEX[(b & 0x0F) as usize]));
        }
    }
    Some(uri)
}

#[cfg(target_os = "linux")]
mod linux_imp {
    use std::io;
    use std::path::Path;
    use std::process::Command;
    use std::sync::OnceLock;

    use cbx_model::PlatformError;

    use super::{
        encode_dbus_file_uri, has_dbus_session_bus_with,
        parse_portal_global_shortcuts_version_reply, parse_secret_collection_unlocked_reply,
    };

    pub(super) fn probe_secret_service_unlocked() -> bool {
        static SECRET_READY: OnceLock<bool> = OnceLock::new();
        *SECRET_READY.get_or_init(|| {
            let dbus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
            let xdg_runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
            if !has_dbus_session_bus_with(
                dbus_addr.as_deref(),
                xdg_runtime_dir.as_deref(),
                |path| path.exists(),
            ) {
                return false;
            }

            let output = Command::new("dbus-send")
                .args([
                    "--session",
                    "--print-reply",
                    "--reply-timeout=150",
                    "--dest=org.freedesktop.secrets",
                    "/org/freedesktop/secrets/aliases/default",
                    "org.freedesktop.DBus.Properties.Get",
                    "string:org.freedesktop.Secret.Collection",
                    "string:Locked",
                ])
                .output();
            match output {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    parse_secret_collection_unlocked_reply(out.status.success(), &stdout)
                }
                Err(_) => false,
            }
        })
    }

    pub(super) fn probe_portal_global_shortcuts() -> bool {
        static PORTAL_READY: OnceLock<bool> = OnceLock::new();
        *PORTAL_READY.get_or_init(|| {
            let dbus_addr = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
            let xdg_runtime_dir = std::env::var("XDG_RUNTIME_DIR").ok();
            if !has_dbus_session_bus_with(
                dbus_addr.as_deref(),
                xdg_runtime_dir.as_deref(),
                |path| path.exists(),
            ) {
                return false;
            }

            let output = Command::new("dbus-send")
                .args([
                    "--session",
                    "--print-reply",
                    "--reply-timeout=150",
                    "--dest=org.freedesktop.portal.Desktop",
                    "/org/freedesktop/portal/desktop",
                    "org.freedesktop.DBus.Properties.Get",
                    "string:org.freedesktop.portal.GlobalShortcuts",
                    "string:version",
                ])
                .output();
            match output {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    parse_portal_global_shortcuts_version_reply(out.status.success(), &stdout)
                }
                Err(_) => false,
            }
        })
    }

    pub(super) fn show_confirm_via_desktop_tools(
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        let mut zenity = Command::new("zenity");
        zenity
            .arg("--question")
            .arg(format!("--title={title}"))
            .arg(format!("--text={message}"))
            .arg(format!("--ok-label={confirm_label}"));
        match zenity.status() {
            Ok(status) => return Ok(status.success()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::debug!(error = %err, "zenity confirm dialog failed; trying kdialog");
            }
        }

        let mut kdialog = Command::new("kdialog");
        kdialog
            .arg("--title")
            .arg(title)
            .arg("--yes-label")
            .arg(confirm_label)
            .arg("--yesno")
            .arg(message);
        match kdialog.status() {
            Ok(status) => return Ok(status.success()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                tracing::debug!(error = %err, "kdialog confirm dialog failed; degrading gracefully");
            }
        }

        tracing::warn!(
            title,
            "neither zenity nor kdialog is available for native Linux confirm dialog; returning false"
        );
        Ok(false)
    }

    fn open_directory_with_xdg(dir: &Path) -> Result<(), PlatformError> {
        let target = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open directory failed: {err}")))?;
        Ok(())
    }

    fn try_dbus_file_manager_show_item(target: &Path) -> bool {
        let resolved = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        let Some(uri) = encode_dbus_file_uri(&resolved) else {
            return false;
        };
        let array_arg = format!("array:string:{uri}");
        Command::new("dbus-send")
            .args([
                "--session",
                "--print-reply",
                "--reply-timeout=800",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
                &array_arg,
                "string:",
            ])
            .output()
            .is_ok_and(|out| out.status.success())
    }

    pub(super) fn reveal_path_on_linux(validated_path: &str) -> Result<(), PlatformError> {
        let target = Path::new(validated_path);
        if !target.exists() {
            if let Some(parent) = target.parent().filter(|p| p.exists()) {
                return open_directory_with_xdg(parent);
            }
            return Err(PlatformError::Unsupported(
                "target file or directory does not exist".to_owned(),
            ));
        }

        if try_dbus_file_manager_show_item(target) {
            return Ok(());
        }

        if target.is_dir() {
            open_directory_with_xdg(target)
        } else {
            open_directory_with_xdg(target.parent().unwrap_or(target))
        }
    }

    pub(super) fn open_url_on_linux(validated_url: &str) -> Result<(), PlatformError> {
        Command::new("xdg-open")
            .arg(validated_url)
            .spawn()
            .map_err(|err| PlatformError::Unsupported(format!("open browser failed: {err}")))?;
        Ok(())
    }
}

impl SystemBackend for LinuxSystemBackend {
    fn detect_capabilities(&self) -> PlatformCapabilities {
        let has_wayland_display =
            std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
        let xdg_session_type = std::env::var("XDG_SESSION_TYPE").ok();
        let is_wayland = is_linux_wayland_env(has_wayland_display, xdg_session_type.as_deref());

        #[cfg(target_os = "linux")]
        let (has_x11_bridge, has_xtest, secret_ready, portal_shortcuts) = {
            let (has_bridge, xtest) = crate::x11_ffi::probe_x11_and_xtest(!is_wayland);
            let secret = linux_imp::probe_secret_service_unlocked();
            let portal = if is_wayland {
                linux_imp::probe_portal_global_shortcuts()
            } else {
                false
            };
            (has_bridge, xtest, secret, portal)
        };
        #[cfg(not(target_os = "linux"))]
        let (has_x11_bridge, has_xtest, secret_ready, portal_shortcuts) = (
            std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty()),
            false,
            false,
            false,
        );

        classify_linux_capabilities_with_portal(
            is_wayland,
            has_wayland_display,
            has_x11_bridge,
            has_xtest,
            secret_ready,
            portal_shortcuts,
        )
    }

    fn local_utc_offset_seconds(&self) -> i32 {
        query_unix_utc_offset_seconds()
    }

    fn trim_process_working_set(&self) {
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            unsafe extern "C" {
                fn malloc_trim(pad: usize) -> i32;
            }
            // SAFETY: `malloc_trim(0)` is a standard thread-safe glibc extension instructing
            // the heap allocator to return free top-of-heap memory pages back to the kernel.
            unsafe {
                let _ = malloc_trim(0);
            }
        }
    }

    fn atomic_swap_directories(&self, a: &Path, b: &Path) -> io::Result<()> {
        if !a.exists() || !b.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "both directories must exist before atomic swap",
            ));
        }
        if !a.is_dir() || !b.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "atomic_swap_directories requires both paths to be directories",
            ));
        }
        if a == b {
            return Ok(());
        }

        #[cfg(target_os = "linux")]
        if crate::x11_ffi::try_renameat2_exchange(a, b)? {
            return Ok(());
        }

        swap_directories_with_rollback(a, b)
    }

    fn show_native_confirm_dialog(
        &self,
        title: &str,
        message: &str,
        confirm_label: &str,
    ) -> io::Result<bool> {
        #[cfg(target_os = "linux")]
        {
            linux_imp::show_confirm_via_desktop_tools(title, message, confirm_label)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (title, message, confirm_label);
            Ok(false)
        }
    }

    fn open_external_url(&self, url: &str) -> Result<(), PlatformError> {
        let valid = validate_external_http_url(url)?;
        #[cfg(target_os = "linux")]
        {
            linux_imp::open_url_on_linux(valid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = valid;
            Err(PlatformError::Unsupported(
                "Linux xdg-open browser launcher is unavailable on non-Linux target".to_owned(),
            ))
        }
    }

    fn reveal_file_in_os(&self, raw_path: &str) -> Result<(), PlatformError> {
        let valid = validate_reveal_path(raw_path)?;
        #[cfg(target_os = "linux")]
        {
            linux_imp::reveal_path_on_linux(valid)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = valid;
            Err(PlatformError::Unsupported(
                "Linux file manager reveal is unavailable on non-Linux target".to_owned(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::{CapabilityState, DisplaySession};

    use super::*;

    #[test]
    fn capability_classifier_covers_x11_xwayland_pure_wayland_and_fail_closed_secrets() {
        let x11_ready = classify_linux_capabilities(false, false, true, true, true);
        assert_eq!(x11_ready.session, DisplaySession::LinuxX11);
        assert!(x11_ready.auto_paste);
        assert!(x11_ready.global_hotkey_supported);
        assert!(x11_ready.native_drag_out);
        assert_eq!(x11_ready.secret_store_policy, SecretStorePolicy::OsKeyring);

        let x11_no_xtest_or_keyring = classify_linux_capabilities(false, false, true, false, false);
        assert_eq!(x11_no_xtest_or_keyring.session, DisplaySession::LinuxX11);
        assert!(!x11_no_xtest_or_keyring.auto_paste);
        assert_eq!(
            x11_no_xtest_or_keyring.secret_store_policy,
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );

        let xwayland = classify_linux_capabilities(true, true, true, true, true);
        assert_eq!(xwayland.session, DisplaySession::LinuxWaylandWithXWayland);
        assert_eq!(
            xwayland.clipboard_watch_mode,
            ClipboardWatchMode::WaylandDataControlPolling
        );
        assert!(!xwayland.auto_paste);
        assert!(xwayland.native_drag_out);

        let pure_wayland = classify_linux_capabilities(true, true, false, false, false);
        assert_eq!(pure_wayland.session, DisplaySession::LinuxWaylandPure);
        assert!(!pure_wayland.native_drag_out);
        assert!(!pure_wayland.absolute_screen_coords);
        assert_eq!(
            pure_wayland.secret_store_policy,
            SecretStorePolicy::LocalProtectedFileWithKeyringMigration
        );
        assert_eq!(
            pure_wayland.global_hotkey_state(),
            CapabilityState::Unsupported
        );
        assert!(pure_wayland.requires_wayland_toggle_binding());

        let wayland_with_portal =
            classify_linux_capabilities_with_portal(true, true, false, false, true, true);
        assert!(wayland_with_portal.portal_global_shortcuts);
        assert_eq!(
            wayland_with_portal.global_hotkey_state(),
            CapabilityState::Degraded
        );
        assert!(!wayland_with_portal.requires_wayland_toggle_binding());
    }

    #[test]
    fn dbus_session_and_secret_service_unlock_probes_are_fail_closed() {
        let valid_bus = Path::new("/run/user/1000/bus");
        assert!(has_dbus_session_bus_with(
            Some("unix:path=/run/user/1000/bus,guid=1234"),
            None,
            |p| p == valid_bus
        ));
        assert!(!has_dbus_session_bus_with(
            Some("unix:path=/run/user/1000/missing"),
            Some("/run/user/1000"),
            |p| p == valid_bus
        ));
        assert!(has_dbus_session_bus_with(
            Some("unix:abstract=/tmp/dbus-abc"),
            None,
            |_| false
        ));
        assert!(has_dbus_session_bus_with(
            Some("unix:runtime=yes"),
            Some("/run/user/1000"),
            |p| p == valid_bus
        ));

        assert!(parse_secret_collection_unlocked_reply(
            true,
            "method return time=1.0 sender=:1.12 -> dest=:1.99 reply_serial=2\n   variant       boolean false\n"
        ));
        // Locked collection (`boolean true`), failed exit, or malformed reply must fail closed.
        assert!(!parse_secret_collection_unlocked_reply(
            true,
            "   variant       boolean true\n"
        ));
        assert!(!parse_secret_collection_unlocked_reply(
            false,
            "   variant       boolean false\n"
        ));
        assert!(!parse_secret_collection_unlocked_reply(true, ""));
        assert!(parse_portal_global_shortcuts_version_reply(
            true,
            "   variant       uint32 1\n"
        ));
        assert!(!parse_portal_global_shortcuts_version_reply(
            true,
            "   variant       uint32 0\n"
        ));
        assert!(!parse_portal_global_shortcuts_version_reply(
            false,
            "   variant       uint32 2\n"
        ));
    }

    #[test]
    fn url_reveal_validation_and_dbus_file_uri_encoding_reject_unsafe_inputs() {
        let backend = LinuxSystemBackend::new();
        assert!(backend.open_external_url("javascript:alert(1)").is_err());
        assert!(backend.open_external_url("file:///etc/passwd").is_err());
        assert!(backend.reveal_file_in_os("   ").is_err());
        assert!(!backend.native_ocr_provider().is_available());

        assert_eq!(
            encode_dbus_file_uri(Path::new("/home/alice/My Photos/a,b 1.png")),
            Some("file:///home/alice/My%20Photos/a%2Cb%201.png".to_owned())
        );
    }
}
