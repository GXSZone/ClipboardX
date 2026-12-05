#![allow(unsafe_code)]

//! Windows L2 micro-crate (`PL-07`): FrostLight system tray host, HKCU startup registration,
//! and zero-polling Named Mutex + blocking Named Event single-instance wakeup IPC.

mod ipc;

use std::path::Path;

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{
    DesktopIntegrationBackend, SingleInstanceGuard, TrayEventCallback, TrayHostHandle,
    TrayMenuLabels, WakeupCallback,
};

/// Windows desktop integration backend (tray + autostart + zero-poll Named Event IPC).
#[derive(Debug, Default)]
pub struct WinDesktopBackend;

impl WinDesktopBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(windows)]
mod tray_imp {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use auto_launch::AutoLaunchBuilder;
    use cbx_model::{PlatformError, TrayEvent};
    use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    pub fn start_tray(
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        let icon = Icon::from_rgba(icon_rgba, icon_width, icon_height)
            .map_err(|e| PlatformError::Tray(format!("invalid tray icon RGBA: {e}")))?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip(tooltip)
            .build()
            .map_err(|e| PlatformError::Tray(format!("create tray icon failed: {e}")))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let receiver = TrayIconEvent::receiver().clone();
        let _ = std::thread::Builder::new()
            .name("cbx-win-tray-events".to_owned())
            .spawn(move || {
                while !stop_worker.load(Ordering::Relaxed) {
                    let Ok(ev) = receiver.recv() else {
                        break;
                    };
                    if stop_worker.load(Ordering::Relaxed) {
                        break;
                    }
                    match ev {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } => callback(TrayEvent::PrimaryClick),
                        TrayIconEvent::Click {
                            button: MouseButton::Right,
                            button_state: MouseButtonState::Up,
                            position,
                            ..
                        } => callback(TrayEvent::OpenCustomMenu {
                            x: position.x.round() as i32,
                            y: position.y.round() as i32,
                        }),
                        _ => {}
                    }
                }
            });

        Ok(TrayHostHandle::new(move || {
            stop.store(true, Ordering::Relaxed);
            drop(tray);
        }))
    }

    pub fn set_autostart(enabled: bool, executable_path: &Path) -> Result<(), PlatformError> {
        let exe_str = executable_path.to_string_lossy();
        let launcher = AutoLaunchBuilder::new()
            .set_app_name("ClipboardX")
            .set_app_path(&exe_str)
            .build()
            .map_err(|e| PlatformError::Tray(format!("init autostart failed: {e}")))?;
        if enabled {
            launcher
                .enable()
                .map_err(|e| PlatformError::Tray(format!("enable autostart failed: {e}")))
        } else {
            let _ = launcher.disable();
            Ok(())
        }
    }

    pub fn is_autostart_enabled() -> Result<bool, PlatformError> {
        let exe = std::env::current_exe()
            .map_err(|e| PlatformError::Tray(format!("current_exe failed: {e}")))?;
        let exe_str = exe.to_string_lossy();
        let launcher = AutoLaunchBuilder::new()
            .set_app_name("ClipboardX")
            .set_app_path(&exe_str)
            .build()
            .map_err(|e| PlatformError::Tray(format!("init autostart failed: {e}")))?;
        launcher
            .is_enabled()
            .map_err(|e| PlatformError::Tray(format!("query autostart failed: {e}")))
    }
}

#[cfg(not(windows))]
mod tray_imp {
    use std::path::Path;

    use cbx_model::PlatformError;
    use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle};

    pub fn start_tray(
        _: Vec<u8>,
        _: u32,
        _: u32,
        _: &str,
        _: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        Ok(TrayHostHandle::noop())
    }
    pub fn set_autostart(_: bool, _: &Path) -> Result<(), PlatformError> {
        Ok(())
    }
    pub fn is_autostart_enabled() -> Result<bool, PlatformError> {
        Ok(false)
    }
}

impl DesktopIntegrationBackend for WinDesktopBackend {
    fn start_tray(
        &self,
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        _labels: &TrayMenuLabels,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        tray_imp::start_tray(icon_rgba, icon_width, icon_height, tooltip, callback)
    }

    fn update_tray_menu_state(&self, _is_paused: bool, _labels: &TrayMenuLabels) {}

    fn set_launch_at_startup(
        &self,
        enabled: bool,
        executable_path: &Path,
    ) -> Result<(), PlatformError> {
        tray_imp::set_autostart(enabled, executable_path)
    }

    fn is_launch_at_startup_enabled(&self) -> Result<bool, PlatformError> {
        tray_imp::is_autostart_enabled()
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
