//! Dual-process architecture separating a zero-GPU thin background daemon (3-8 MiB RSS)
//! from an ephemeral GPUI UI worker process spawned on demand and exited upon panel dismissal.

pub mod host;
pub mod ipc;
pub(crate) mod paste_worker;
pub(crate) mod shared;
#[cfg(feature = "gui")]
pub mod worker_bridge;

use std::path::{Path, PathBuf};

use cbx_model::{PlatformCapabilities, SettingsTab};

/// CLI flag invoking the ephemeral GPUI UI worker spawned by the resident thin daemon.
pub const UI_WORKER_CLI_FLAG: &str = "--ui-worker";
/// CLI flag instructing the thin daemon to run an automated standby + worker-cycle memory check.
pub const DAEMON_SMOKE_CLI_FLAG: &str = "--daemon-smoke-test";
/// CLI flag requesting the UI worker to open directly into a specific settings tab.
pub const OPEN_SETTINGS_CLI_FLAG: &str = "--open-settings";
/// CLI flag instructing the ephemeral UI worker to use isolated local key storage (smoke tests).
pub const ISOLATED_SECRET_CLI_FLAG: &str = "--isolated-secret";
/// Environment override forcing single-process GPUI mode for diagnostics or benchmarking.
pub const SINGLE_PROCESS_ENV_VAR: &str = "CLIPBOARDX_SINGLE_PROCESS";

/// Parsed launch parameters for an ephemeral `--ui-worker` child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UiWorkerLaunchArgs {
    pub is_ui_worker: bool,
    pub isolated_local_secret: bool,
    pub initial_settings_tab: Option<SettingsTab>,
}

/// Parses `--ui-worker`, `--isolated-secret`, and optional `--open-settings <tab>` arguments.
pub fn parse_ui_worker_args(args: &[String]) -> UiWorkerLaunchArgs {
    let mut is_ui_worker = false;
    let mut isolated_local_secret = false;
    let mut initial_settings_tab = None;
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == UI_WORKER_CLI_FLAG {
            is_ui_worker = true;
        } else if arg == ISOLATED_SECRET_CLI_FLAG {
            isolated_local_secret = true;
        } else if arg == OPEN_SETTINGS_CLI_FLAG {
            initial_settings_tab = iter
                .next()
                .and_then(|raw| parse_settings_tab_arg(raw))
                .or(Some(SettingsTab::GeneralPaste));
        } else if let Some(val) = arg.strip_prefix("--open-settings=") {
            initial_settings_tab = parse_settings_tab_arg(val).or(Some(SettingsTab::GeneralPaste));
        }
    }
    UiWorkerLaunchArgs {
        is_ui_worker,
        isolated_local_secret,
        initial_settings_tab,
    }
}

/// Returns `true` when `--daemon-smoke-test` was explicitly requested on the command line.
pub fn is_daemon_smoke_requested(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| arg == DAEMON_SMOKE_CLI_FLAG)
}

/// Returns `true` when the primary instance should enter the zero-GPU thin daemon host loop
/// instead of booting GPUI directly inside the resident process.
pub fn should_use_ephemeral_ui_worker(
    caps: &PlatformCapabilities,
    single_process_env: Option<&str>,
) -> bool {
    if !caps.prefers_ephemeral_ui_worker() {
        return false;
    }
    let forced_single = single_process_env.is_some_and(|raw| {
        let trimmed = raw.trim();
        trimmed == "1"
            || trimmed.eq_ignore_ascii_case("true")
            || trimmed.eq_ignore_ascii_case("yes")
    });
    !forced_single
}

/// Resolves the sibling `clipboardx` GUI executable when invoked from `clipboardx-daemon`,
/// falling back to `current_exe` for single-binary installations.
pub fn resolve_sibling_ui_binary(current_exe: &Path) -> PathBuf {
    let Some(file_name) = current_exe.file_name().and_then(|n| n.to_str()) else {
        return current_exe.to_path_buf();
    };
    let candidate_name = if let Some(prefix) = file_name.strip_suffix("-daemon") {
        prefix.to_owned()
    } else if let Some(prefix) = file_name.strip_suffix("-daemon.exe") {
        format!("{prefix}.exe")
    } else {
        return current_exe.to_path_buf();
    };
    let candidate = current_exe.with_file_name(candidate_name);
    if candidate.is_file() {
        candidate
    } else {
        current_exe.to_path_buf()
    }
}

/// Resolves the sibling zero-GPU `clipboardx-daemon` executable when invoked from `clipboardx`,
/// returning `None` when running in single-binary distributions.
pub fn resolve_sibling_daemon_binary(current_exe: &Path) -> Option<PathBuf> {
    let file_name = current_exe.file_name()?.to_str()?;
    if file_name.contains("-daemon") {
        return None;
    }
    let candidate_name = if let Some(stem) = file_name.strip_suffix(".exe") {
        format!("{stem}-daemon.exe")
    } else {
        format!("{file_name}-daemon")
    };
    let candidate = current_exe.with_file_name(candidate_name);
    candidate.is_file().then_some(candidate)
}

/// Serializes a [`SettingsTab`] into a stable lowercase CLI token.
pub const fn settings_tab_cli_token(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::GeneralPaste => "general",
        SettingsTab::WindowSticker => "window",
        SettingsTab::Hotkeys => "hotkeys",
        SettingsTab::AppearanceTheme => "appearance",
        SettingsTab::AccountVault => "vault",
        SettingsTab::PrivacyFilter => "privacy",
        SettingsTab::StorageBackup => "storage",
        SettingsTab::OcrPlugins => "ocr",
        SettingsTab::AboutUpdates => "about",
    }
}

/// Parses a lowercase CLI token back into [`SettingsTab`].
pub fn parse_settings_tab_arg(raw: &str) -> Option<SettingsTab> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "general" => Some(SettingsTab::GeneralPaste),
        "window" => Some(SettingsTab::WindowSticker),
        "hotkeys" => Some(SettingsTab::Hotkeys),
        "appearance" => Some(SettingsTab::AppearanceTheme),
        "vault" => Some(SettingsTab::AccountVault),
        "privacy" => Some(SettingsTab::PrivacyFilter),
        "storage" => Some(SettingsTab::StorageBackup),
        "ocr" => Some(SettingsTab::OcrPlugins),
        "about" => Some(SettingsTab::AboutUpdates),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use cbx_model::ClipboardWatchMode;

    use super::*;

    #[test]
    fn ephemeral_ui_worker_policy_enables_on_linux_and_honors_single_process_override() {
        assert!(!should_use_ephemeral_ui_worker(
            &PlatformCapabilities::windows_desktop(),
            None
        ));
        assert!(!should_use_ephemeral_ui_worker(
            &PlatformCapabilities::macos_cocoa(true),
            None
        ));
        let linux_wl = PlatformCapabilities::linux_wayland(
            true,
            ClipboardWatchMode::WaylandDataControlEventStream,
        );
        assert!(should_use_ephemeral_ui_worker(&linux_wl, None));
        assert!(should_use_ephemeral_ui_worker(
            &PlatformCapabilities::linux_x11(),
            Some("0")
        ));
        assert!(!should_use_ephemeral_ui_worker(&linux_wl, Some("1")));
        assert!(!should_use_ephemeral_ui_worker(&linux_wl, Some("true")));
    }

    #[test]
    fn ui_worker_cli_args_and_settings_tab_tokens_roundtrip() {
        let parsed = parse_ui_worker_args(&[
            "clipboardx".to_owned(),
            UI_WORKER_CLI_FLAG.to_owned(),
            ISOLATED_SECRET_CLI_FLAG.to_owned(),
            OPEN_SETTINGS_CLI_FLAG.to_owned(),
            "vault".to_owned(),
        ]);
        assert!(parsed.is_ui_worker);
        assert!(parsed.isolated_local_secret);
        assert_eq!(parsed.initial_settings_tab, Some(SettingsTab::AccountVault));

        for &tab in SettingsTab::ALL {
            assert_eq!(
                parse_settings_tab_arg(settings_tab_cli_token(tab)),
                Some(tab)
            );
        }
    }

    #[test]
    fn sibling_daemon_and_ui_binary_resolution_handles_unix_and_windows_names() {
        let dir = std::env::temp_dir().join(format!("cbx_sibling_bin_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let ui = dir.join("clipboardx");
        let daemon = dir.join("clipboardx-daemon");
        let _ = std::fs::write(&ui, b"");
        let _ = std::fs::write(&daemon, b"");

        assert_eq!(resolve_sibling_ui_binary(&daemon), ui);
        assert_eq!(resolve_sibling_daemon_binary(&ui), Some(daemon.clone()));
        assert_eq!(resolve_sibling_daemon_binary(&daemon), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
