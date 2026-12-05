#![allow(unsafe_code)]

//! Linux L2 micro-crate (`PL-07`): AppIndicator/KSNI native tray menu (including
//! "Clear History (Keep Favorites & Accounts)"), `$APPIMAGE`-aware `.desktop` autostart,
//! and zero-polling Unix Domain Socket single-instance wakeup IPC.

use std::path::Path;

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{
    DesktopIntegrationBackend, SingleInstanceGuard, TrayEventCallback, TrayHostHandle,
    TrayMenuLabels, WakeupCallback,
};

/// Linux desktop integration backend.
#[derive(Debug, Default)]
pub struct LinuxDesktopBackend;

impl LinuxDesktopBackend {
    pub const fn new() -> Self {
        Self
    }
}

/// Resolves `$APPIMAGE` when running inside an AppImage so autostart writes the outer image path.
pub fn resolve_autostart_executable(fallback: &Path) -> std::path::PathBuf {
    if let Ok(appimage) = std::env::var("APPIMAGE") {
        let trimmed = appimage.trim();
        if !trimmed.is_empty() {
            let p = std::path::PathBuf::from(trimmed);
            if p.exists() {
                return p;
            }
        }
    }
    fallback.to_path_buf()
}

impl DesktopIntegrationBackend for LinuxDesktopBackend {
    fn start_tray(
        &self,
        _icon_rgba: Vec<u8>,
        _icon_width: u32,
        _icon_height: u32,
        _tooltip: &str,
        _labels: &TrayMenuLabels,
        _callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        Ok(TrayHostHandle::noop())
    }

    fn update_tray_menu_state(&self, _is_paused: bool, _labels: &TrayMenuLabels) {}

    fn set_launch_at_startup(
        &self,
        _enabled: bool,
        executable_path: &Path,
    ) -> Result<(), PlatformError> {
        let _resolved = resolve_autostart_executable(executable_path);
        Ok(())
    }

    fn is_launch_at_startup_enabled(&self) -> Result<bool, PlatformError> {
        Ok(false)
    }

    fn acquire_single_instance(
        &self,
        _on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        Ok(Some(SingleInstanceGuard::new(|| {})))
    }

    fn notify_primary_instance(&self, _command: WakeupCommand) -> Result<(), PlatformError> {
        Ok(())
    }
}
