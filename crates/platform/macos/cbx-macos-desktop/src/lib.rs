#![allow(unsafe_code)]

//! macOS desktop integration backend: `NSStatusItem` tray host, LaunchAgent autostart with
//! App Translocation checks, and zero-polling Unix Domain Socket single-instance wakeup IPC.

mod autostart;
mod ipc;
mod tray;

use std::path::Path;

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{
    DesktopIntegrationBackend, SingleInstanceGuard, TrayEventCallback, TrayHostHandle,
    TrayMenuLabels, WakeupCallback,
};

pub use autostart::{is_app_translocated_path, validate_macos_autostart_path};
pub use ipc::{
    ExclusiveFileLock, decode_wakeup_command, default_instance_paths, encode_wakeup_command,
    instance_paths_for,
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
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        _labels: &TrayMenuLabels,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        tray::start_tray(icon_rgba, icon_width, icon_height, tooltip, callback)
    }

    fn update_tray_menu_state(&self, _is_paused: bool, _labels: &TrayMenuLabels) {}

    fn set_launch_at_startup(
        &self,
        enabled: bool,
        executable_path: &Path,
    ) -> Result<(), PlatformError> {
        autostart::set_launch_at_startup(enabled, executable_path)
    }

    fn is_launch_at_startup_enabled(&self) -> Result<bool, PlatformError> {
        autostart::is_launch_at_startup_enabled()
    }

    fn acquire_single_instance(
        &self,
        on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError> {
        ipc::acquire_single_instance(on_wakeup)
    }

    fn notify_primary_instance(&self, command: WakeupCommand) -> Result<(), PlatformError> {
        ipc::notify_primary_instance(command)
    }
}
