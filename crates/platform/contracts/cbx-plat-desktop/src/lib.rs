#![forbid(unsafe_code)]

//! L1 contract micro-crate (`PL-07`): system tray host (unified FrostLight icon + clear-history
//! menu item), launch-at-startup registration, and zero-polling blocking single-instance IPC.

use std::path::Path;

use cbx_model::{PlatformError, TrayEvent, WakeupCommand};

/// Localized labels for OS-native tray menus (Linux AppIndicator/KSNI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayMenuLabels {
    pub toggle_panel: String,
    pub pause_monitoring: String,
    pub resume_monitoring: String,
    pub clear_history_keep_fav_and_accounts: String,
    pub open_settings: String,
    pub quit: String,
}

/// Callback receiving semantic tray clicks or custom menu coordinates.
pub type TrayEventCallback = Box<dyn Fn(TrayEvent) + Send + Sync>;

/// Callback invoked immediately when a secondary process signals this primary instance.
pub type WakeupCallback = Box<dyn Fn(WakeupCommand) + Send + Sync>;

/// RAII handle keeping the system tray icon alive on its owning thread until dropped.
pub struct TrayHostHandle {
    on_drop: Option<Box<dyn FnOnce()>>,
}

impl TrayHostHandle {
    pub fn new(on_drop: impl FnOnce() + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }

    pub fn noop() -> Self {
        Self { on_drop: None }
    }
}

impl Drop for TrayHostHandle {
    fn drop(&mut self) {
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

/// RAII handle owning the OS single-instance lock and blocking IPC wakeup listener.
pub struct SingleInstanceGuard {
    on_drop: Option<Box<dyn FnOnce() + Send>>,
}

impl SingleInstanceGuard {
    pub fn new(on_drop: impl FnOnce() + Send + 'static) -> Self {
        Self {
            on_drop: Some(Box::new(on_drop)),
        }
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(f) = self.on_drop.take() {
            f();
        }
    }
}

/// Single-responsibility OS backend contract for tray hosting, autostart, and single-instance IPC.
pub trait DesktopIntegrationBackend: Send + Sync {
    /// Creates the system tray icon from RGBA bytes (unified FrostLight `tray_icon_64.png`).
    fn start_tray(
        &self,
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        labels: &TrayMenuLabels,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError>;

    /// Updates paused state and localized labels on OS-native tray menus.
    fn update_tray_menu_state(&self, is_paused: bool, labels: &TrayMenuLabels);

    /// Configures or queries OS login autostart for `executable_path`.
    fn set_launch_at_startup(
        &self,
        enabled: bool,
        executable_path: &Path,
    ) -> Result<(), PlatformError>;
    fn is_launch_at_startup_enabled(&self) -> Result<bool, PlatformError>;

    /// Acquires the single-instance lock and starts a zero-polling blocking wakeup IPC listener
    /// (Windows Named Event / macOS & Linux Unix Domain Socket).
    /// Returns `Ok(None)` when another primary instance is already running.
    fn acquire_single_instance(
        &self,
        on_wakeup: WakeupCallback,
    ) -> Result<Option<SingleInstanceGuard>, PlatformError>;

    /// Signals an already-running primary instance immediately without writing polling files.
    fn notify_primary_instance(&self, command: WakeupCommand) -> Result<(), PlatformError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_labels_include_clear_history_keep_fav_and_accounts() {
        let labels = TrayMenuLabels {
            toggle_panel: "显示/隐藏".to_owned(),
            pause_monitoring: "暂停监听".to_owned(),
            resume_monitoring: "恢复监听".to_owned(),
            clear_history_keep_fav_and_accounts: "一键清除历史（保留收藏与账号）".to_owned(),
            open_settings: "设置".to_owned(),
            quit: "退出".to_owned(),
        };
        assert!(labels.clear_history_keep_fav_and_accounts.contains("收藏"));
        assert!(labels.clear_history_keep_fav_and_accounts.contains("账号"));
    }
}
