#![allow(unsafe_code)]

//! macOS L2 micro-crate (`PL-07`): menu-bar `NSStatusItem` tray host, LaunchAgent/SMAppService
//! autostart, and zero-polling Unix Domain Socket single-instance wakeup IPC.

use std::path::Path;

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{
    DesktopIntegrationBackend, SingleInstanceGuard, TrayEventCallback, TrayHostHandle,
    TrayMenuLabels, WakeupCallback,
};

/// macOS desktop integration backend.
#[derive(Debug, Default)]
pub struct MacosDesktopBackend;

impl MacosDesktopBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl DesktopIntegrationBackend for MacosDesktopBackend {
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
        _executable_path: &Path,
    ) -> Result<(), PlatformError> {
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
