#![forbid(unsafe_code)]

//! Linux: AppIndicator/KSNI native tray menu (including
//! "Clear History (Keep Favorites & Accounts)"), `$APPIMAGE`-aware `.config/autostart/clipboardx.desktop`
//! autostart, and zero-polling Unix Domain Socket single-instance wakeup IPC.

pub mod autostart;
pub mod ipc;
pub mod tray;

use std::path::Path;

use cbx_model::{PlatformError, WakeupCommand};
use cbx_plat_desktop::{
    DesktopIntegrationBackend, SingleInstanceGuard, TrayEventCallback, TrayHostHandle,
    TrayMenuLabels, WakeupCallback,
};

pub use autostart::resolve_autostart_executable;

/// Linux desktop integration backend.
#[derive(Debug, Default)]
pub struct LinuxDesktopBackend;

impl LinuxDesktopBackend {
    pub const fn new() -> Self {
        Self
    }
}

impl DesktopIntegrationBackend for LinuxDesktopBackend {
    fn start_tray(
        &self,
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        labels: &TrayMenuLabels,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        tray::start_tray(
            icon_rgba,
            icon_width,
            icon_height,
            tooltip,
            labels,
            callback,
        )
    }

    fn update_tray_menu_state(&self, is_paused: bool, labels: &TrayMenuLabels) {
        tray::update_tray_menu_state(is_paused, labels);
    }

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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use cbx_model::TrayMenuAction;

    use super::*;
    use crate::autostart::{
        format_desktop_exec_path, is_autostart_enabled_in_dir, render_autostart_desktop_entry,
        resolve_autostart_dir, resolve_autostart_executable_with, set_autostart_in_dir,
    };
    use crate::ipc::{
        ExplicitUnlockFileGuard, decode_wakeup_command, encode_wakeup_command,
        runtime_ipc_paths_for,
    };
    use crate::tray::{TrayActionIdMap, pause_label_for_state};

    #[test]
    fn autostart_resolves_appimage_quotes_spaces_and_writes_desktop_file() {
        let mount_exe = Path::new("/tmp/.mount_Clipbo/usr/bin/clipboardx");
        let appimage = "/home/alice/My Apps/ClipboardX.AppImage";
        let resolved = resolve_autostart_executable_with(mount_exe, Some(appimage), |p| {
            p == Path::new(appimage)
        });
        assert_eq!(resolved, PathBuf::from(appimage));
        assert_eq!(
            format_desktop_exec_path(&resolved),
            "\"/home/alice/My Apps/ClipboardX.AppImage\""
        );
        assert_eq!(
            format_desktop_exec_path(Path::new("/usr/bin/clipboardx")),
            "/usr/bin/clipboardx"
        );

        let entry = render_autostart_desktop_entry(&resolved);
        assert!(entry.contains("Exec=\"/home/alice/My Apps/ClipboardX.AppImage\" --minimized"));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));

        assert_eq!(
            resolve_autostart_dir(Some("/custom/cfg"), Some("/home/alice")),
            Some(PathBuf::from("/custom/cfg/autostart"))
        );
        assert_eq!(
            resolve_autostart_dir(None, Some("/home/alice")),
            Some(PathBuf::from("/home/alice/.config/autostart"))
        );

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "cbx-linux-autostart-test-{}-{nanos}",
            std::process::id()
        ));
        assert!(!is_autostart_enabled_in_dir(&dir));
        assert!(set_autostart_in_dir(&dir, true, Path::new("/usr/bin/clipboardx")).is_ok());
        assert!(dir.join("clipboardx.desktop").is_file());
        assert!(is_autostart_enabled_in_dir(&dir));
        assert!(set_autostart_in_dir(&dir, false, Path::new("/usr/bin/clipboardx")).is_ok());
        assert!(!dir.join("clipboardx.desktop").exists());
        assert!(!is_autostart_enabled_in_dir(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wakeup_ipc_wire_codec_and_file_lock_behave_safely() {
        assert_eq!(
            decode_wakeup_command(encode_wakeup_command(WakeupCommand::ShowPanel)),
            WakeupCommand::ShowPanel
        );
        assert_eq!(
            decode_wakeup_command(encode_wakeup_command(WakeupCommand::TogglePanel)),
            WakeupCommand::TogglePanel
        );
        assert_eq!(
            decode_wakeup_command(b"  TOGGLE \r\n"),
            WakeupCommand::TogglePanel
        );
        assert_eq!(decode_wakeup_command(b"unknown"), WakeupCommand::ShowPanel);

        let (lock, sock) = runtime_ipc_paths_for(Path::new("/run/user/1000"), "../bad/user!");
        assert_eq!(
            lock,
            PathBuf::from("/run/user/1000/clipboardx-instance-baduser.lock")
        );
        assert_eq!(
            sock,
            PathBuf::from("/run/user/1000/clipboardx-wakeup-baduser.sock")
        );

        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let test_lock = std::env::temp_dir().join(format!(
            "cbx-linux-lock-test-{}-{nanos}.lock",
            std::process::id()
        ));
        let first = ExplicitUnlockFileGuard::try_acquire(&test_lock);
        assert!(matches!(first, Ok(Some(_))));
        let second = ExplicitUnlockFileGuard::try_acquire(&test_lock);
        assert!(matches!(second, Ok(None)));
        drop(first);
        let third = ExplicitUnlockFileGuard::try_acquire(&test_lock);
        assert!(matches!(third, Ok(Some(_))));
        drop(third);
        let _ = std::fs::remove_file(&test_lock);
    }

    #[test]
    fn tray_menu_id_map_resolves_all_five_semantic_actions() {
        let map = TrayActionIdMap {
            toggle_id: "m1".to_owned(),
            pause_id: "m2".to_owned(),
            clear_history_id: "m3".to_owned(),
            settings_id: "m4".to_owned(),
            quit_id: "m5".to_owned(),
        };
        assert_eq!(map.resolve("m1"), Some(TrayMenuAction::TogglePanel));
        assert_eq!(
            map.resolve("m2"),
            Some(TrayMenuAction::TogglePauseMonitoring)
        );
        assert_eq!(
            map.resolve("m3"),
            Some(TrayMenuAction::ClearHistoryKeepFavoritesAndAccounts)
        );
        assert_eq!(map.resolve("m4"), Some(TrayMenuAction::OpenSettings));
        assert_eq!(map.resolve("m5"), Some(TrayMenuAction::Quit));
        assert_eq!(map.resolve("other"), None);

        let labels = TrayMenuLabels {
            toggle_panel: "Show".to_owned(),
            pause_monitoring: "Pause".to_owned(),
            resume_monitoring: "Resume".to_owned(),
            clear_history_keep_fav_and_accounts: "Clear".to_owned(),
            open_settings: "Settings".to_owned(),
            quit: "Quit".to_owned(),
        };
        assert_eq!(pause_label_for_state(false, &labels), "Pause");
        assert_eq!(pause_label_for_state(true, &labels), "Resume");
    }
}
