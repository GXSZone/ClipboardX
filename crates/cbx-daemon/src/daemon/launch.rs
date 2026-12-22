//! Shared process startup and relaunch paths for the desktop binary and the thin daemon.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cbx_engine::{AppPaths, paths::cli_options};
use cbx_model::{ClipboardXError, SingleInstanceWakeup};
use cbx_platform::{PlatformBundle, SystemBackend, send_single_instance_wakeup};
use cbx_updater::{
    UpdateRecoveryNotice, UpdateStartupGuard, begin_startup_session, handle_updater_cli_args,
};

use crate::daemon;
use cbx_runtime::{diagnose, logging};

/// Fallback executable display name used when the daemon binary is launched with a bare argv[0].
const DAEMON_BIN_NAME: &str = "clipboardx-daemon";

fn delegate_to_ui_binary(cli_args: &[String]) -> ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        return ExitCode::FAILURE;
    };
    let ui_bin = cbx_runtime::daemon::shared::resolve_sibling_ui_binary(&exe);
    if ui_bin == exe {
        let _ = writeln!(
            std::io::stderr(),
            "clipboardx-daemon: sibling `clipboardx` GUI binary not found"
        );
        return ExitCode::FAILURE;
    }
    match Command::new(ui_bin).args(&cli_args[1..]).status() {
        Ok(status) => status
            .code()
            .and_then(|c| u8::try_from(c).ok())
            .map(ExitCode::from)
            .unwrap_or(ExitCode::FAILURE),
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "clipboardx-daemon failed to launch GUI binary: {err}"
            );
            ExitCode::FAILURE
        }
    }
}

/// Runs the zero-GPU `clipboardx-daemon` binary entry point.
pub fn run_daemon_binary() -> ExitCode {
    let Some(cli_args) = startup_args(DAEMON_BIN_NAME) else {
        return ExitCode::SUCCESS;
    };

    if daemon::has_flag(&cli_args, daemon::INSTALL_GNOME_EXTENSION_CLI_FLAG) {
        return run_install_companion_bridge_cli();
    }
    if daemon::has_flag(&cli_args, "--smoke-test")
        || daemon::has_flag(&cli_args, daemon::UI_WORKER_CLI_FLAG)
        || daemon::has_flag(&cli_args, daemon::CHECK_UPDATE_ONCE_CLI_FLAG)
        || daemon::has_flag(&cli_args, daemon::SYNC_WEBDAV_ONCE_CLI_FLAG)
    {
        return delegate_to_ui_binary(&cli_args);
    }

    let cli_data_dir = cbx_engine::extract_cli_data_dir_arg(&cli_args).or_else(|| {
        std::env::var("CLIPBOARDX_DATA_DIR")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
    });

    if daemon::is_daemon_smoke_requested(&cli_args) {
        return run_daemon_smoke_test(cli_data_dir);
    }

    let platform = PlatformBundle::detect();
    if !daemon::should_use_ephemeral_ui_worker(
        &platform.capabilities(),
        std::env::var(daemon::SINGLE_PROCESS_ENV_VAR)
            .ok()
            .as_deref(),
    ) {
        return delegate_to_ui_binary(&cli_args);
    }

    if let Some(exit_code) = handle_updater_cli_args(&cli_args, platform.system.as_ref()) {
        return exit_code;
    }

    let paste_slot = match parse_cli_paste_slot_or_report(&cli_args) {
        Ok(slot) => slot,
        Err(code) => return code,
    };
    let toggle_requested = daemon::has_flag(&cli_args, "--toggle");
    let start_minimized = daemon::is_start_minimized_requested(&cli_args, toggle_requested);

    let instance_guard = match acquire_or_wake(&platform, toggle_requested, paste_slot) {
        SingleInstanceAttempt::Acquired(guard) => guard,
        SingleInstanceAttempt::SignaledExisting => return ExitCode::SUCCESS,
        SingleInstanceAttempt::LockFailed => return ExitCode::FAILURE,
        SingleInstanceAttempt::SignalFailed(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX failed to deliver command to running instance: {err}"
            );
            return ExitCode::FAILURE;
        }
    };
    if paste_slot.is_some() {
        let _ = writeln!(
            std::io::stderr(),
            "ClipboardX is not running; start it first (e.g. `clipboardx --minimized`) before using --paste-slot"
        );
        return ExitCode::FAILURE;
    }

    let paths = match AppPaths::reconcile_startup_migration_and_resolve() {
        Ok((paths, _notice)) => paths,
        Err(err) => {
            let err_text = err.to_string();
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX daemon failed to resolve data directory: {err_text}"
            );
            if !is_update_handoff_launch(&cli_args)
                && let Ok(fallback) =
                    AppPaths::resolve_for_os(platform.capabilities().os_kind(), |k| {
                        std::env::var_os(k)
                    })
            {
                present_bootstrap_failure_dialog(platform.system.as_ref(), &fallback, &err_text);
            }
            return ExitCode::FAILURE;
        }
    };

    let log_guard =
        logging::init_logging_at_with_role(&paths.logs_dir, logging::LogProcessRole::Daemon);
    let mut startup_guard = begin_startup_session(&paths.data_dir);
    if startup_guard.should_abort_startup() {
        tracing::error!("invalid ClipboardX update startup request");
        return ExitCode::FAILURE;
    }

    let exit_code = match run_daemon(
        paths.clone(),
        cli_data_dir.as_deref(),
        start_minimized,
        &mut startup_guard,
        &platform.system,
    ) {
        Ok(code) => code,
        Err(err) => {
            let err_text = err.to_string();
            tracing::error!(error = %err, "ClipboardX zero-GPU thin daemon failed");
            let _ = writeln!(std::io::stderr(), "ClipboardX failed to initialize: {err}");
            if !is_update_handoff_launch(&cli_args) {
                present_bootstrap_failure_dialog(platform.system.as_ref(), &paths, &err_text);
            }
            ExitCode::FAILURE
        }
    };

    drop(startup_guard);
    drop(log_guard);
    drop(instance_guard);
    if let Err(err) = relaunch_if_requested(&cli_args, platform.system.as_ref()) {
        let _ = writeln!(std::io::stderr(), "ClipboardX relaunch failed: {err}");
        return ExitCode::FAILURE;
    }

    exit_code
}

pub fn detect_saved_locale(config_path: &Path) -> &'static str {
    let Ok(raw) = std::fs::read_to_string(config_path) else {
        return "zh-CN";
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            break;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "locale" {
            let val = val.split('#').next().unwrap_or(val).trim();
            let unquoted = val
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(val);
            if unquoted == "en-US" {
                return "en-US";
            }
            if unquoted == "zh-CN" {
                return "zh-CN";
            }
        }
    }
    "zh-CN"
}

pub fn format_bootstrap_failure_dialog(
    locale: &str,
    error_message: &str,
    logs_dir: &Path,
) -> (String, String, String) {
    let logs_display = logs_dir.display().to_string();
    let title = cbx_runtime::t!("app.startup_failed_title", locale = locale).into_owned();
    let message = cbx_runtime::t!(
        "app.startup_failed_message",
        locale = locale,
        error = error_message,
        logs_dir = logs_display
    )
    .into_owned();
    let open_logs = cbx_runtime::t!("app.startup_failed_open_logs", locale = locale).into_owned();
    (title, message, open_logs)
}

/// Presents a native OS error dialog offering to reveal the logs directory when startup fails.
pub fn present_bootstrap_failure_dialog(
    system: &dyn SystemBackend,
    paths: &AppPaths,
    error_message: &str,
) {
    let locale = detect_saved_locale(&paths.config_path);
    cbx_runtime::i18n::set_locale(locale);
    let (title, message, open_logs_label) =
        format_bootstrap_failure_dialog(locale, error_message, &paths.logs_dir);
    match system.show_native_confirm_dialog(&title, &message, &open_logs_label) {
        Ok(true) => {
            let _ = std::fs::create_dir_all(&paths.logs_dir);
            if let Err(err) = system.reveal_file_in_os(&paths.logs_dir.to_string_lossy()) {
                tracing::warn!(error = %err, "could not open ClipboardX logs directory");
            }
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(error = %err, "could not display ClipboardX startup failure dialog");
        }
    }
}

pub fn is_update_handoff_launch(args: &[String]) -> bool {
    daemon::has_flag(args, "--start-macos-update")
}

/// Handle immediate requests without acquiring the single-instance lock or initializing a GUI.
pub fn startup_args(default_bin_name: &'static str) -> Option<Vec<String>> {
    cbx_runtime::daemon::shared::record_initial_launch_executable();
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--native-ocr-worker")) {
        run_native_ocr_worker_and_exit();
    }

    let args: Vec<String> = std::env::args().collect();
    let text = if let Some(early) = daemon::detect_early_cli_action(&args) {
        let bin_name = daemon::cli_binary_display_name(&args, default_bin_name);
        match early {
            daemon::EarlyCliAction::Help => {
                daemon::format_cli_help(&bin_name, env!("CARGO_PKG_VERSION"))
            }
            daemon::EarlyCliAction::Version => {
                daemon::format_cli_version(&bin_name, env!("CARGO_PKG_VERSION"))
            }
        }
    } else if daemon::has_flag(&args, "--diagnose") {
        let paths = AppPaths::resolve_default().ok();
        let report = diagnose::collect_diagnostic_report(&PlatformBundle::detect(), paths.as_ref());
        diagnose::format_diagnostic_markdown(&report)
    } else {
        return Some(args);
    };
    let _ = writeln!(std::io::stdout(), "{text}");
    let _ = std::io::stdout().flush();
    None
}

/// Installs or updates the optional desktop-shell companion bridge extension from CLI and prints
/// a concise status summary to stdout/stderr.
pub fn run_install_companion_bridge_cli() -> ExitCode {
    let platform = PlatformBundle::detect();
    match platform.system.install_desktop_companion_bridge() {
        Ok(report) => {
            let _ = writeln!(
                std::io::stdout(),
                "Installed companion bridge to: {}",
                report.install_dir
            );
            if report.status_after.is_active() {
                let _ = writeln!(
                    std::io::stdout(),
                    "Status: active (org.clipboardx.GnomeBridge is live). Restart ClipboardX if it was already running."
                );
            } else if report.restart_session_recommended {
                let _ = writeln!(
                    std::io::stdout(),
                    "Status: installed (inactive). Log out and back into your GNOME Wayland session, then run `gnome-extensions enable clipboardx-bridge@gxszone.github.io`."
                );
            } else {
                let _ = writeln!(
                    std::io::stdout(),
                    "Status: installed (enabled_automatically={}). Enable `ClipboardX Wayland Bridge` in GNOME Extensions if needed.",
                    report.enabled_automatically
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "Companion bridge installation failed: {err}"
            );
            ExitCode::FAILURE
        }
    }
}

fn parse_native_ocr_worker_lang_hint(args: &[String]) -> Option<String> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--lang" {
            return iter
                .next()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
        }
        if let Some(val) = arg.strip_prefix("--lang=") {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn run_native_ocr_worker_and_exit() -> ! {
    let args: Vec<String> = std::env::args().collect();
    let lang_hint = parse_native_ocr_worker_lang_hint(&args);
    let mut png_bytes = Vec::new();
    let provider = PlatformBundle::detect().system.native_ocr_provider();
    let exit_code = match std::io::stdin().read_to_end(&mut png_bytes) {
        Ok(_) => match provider.recognize_png(&png_bytes, lang_hint.as_deref()) {
            Ok(output) => {
                let _ = std::io::stdout().write_all(output.full_text.as_bytes());
                let _ = std::io::stdout().flush();
                0
            }
            Err(err) => {
                let _ = writeln!(std::io::stderr(), "{err}");
                1
            }
        },
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "read stdin failed: {err}");
            1
        }
    };
    std::process::exit(exit_code);
}

pub fn confirm_startup(
    guard: &mut UpdateStartupGuard,
    system: &Arc<dyn SystemBackend>,
    recovery_notice: Option<UpdateRecoveryNotice>,
) {
    guard.confirm_startup_ready();
    if let Some(notice) = recovery_notice {
        let system = Arc::clone(system);
        if let Err(err) = std::thread::Builder::new()
            .name("clipboardx-update-recovery-notice".to_owned())
            .spawn(move || present_update_recovery_notice(&notice, system.as_ref()))
        {
            tracing::warn!(error = %err, "failed to spawn update recovery notice thread");
        }
    }
}

fn present_update_recovery_notice(notice: &UpdateRecoveryNotice, system: &dyn SystemBackend) {
    let title = cbx_runtime::t!("settings.about.recovery_title");
    let message = cbx_runtime::t!(
        "settings.about.recovery_message",
        error = notice.error_message,
        path = notice.retained_previous_path.display()
    );
    let reveal = cbx_runtime::t!("settings.about.recovery_reveal");
    match system.show_native_confirm_dialog(&title, &message, &reveal) {
        Ok(true) => {
            if let Err(err) = notice.reveal_retained_backup(system) {
                tracing::warn!(error = %err, "could not reveal previous ClipboardX application");
            }
        }
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(error = %err, "could not display ClipboardX update recovery dialog");
        }
    }
}

pub fn run_daemon(
    paths: AppPaths,
    cli_data_dir: Option<&Path>,
    start_minimized: bool,
    startup_guard: &mut UpdateStartupGuard,
    system: &Arc<dyn SystemBackend>,
) -> Result<ExitCode, ClipboardXError> {
    let recovery_notice = startup_guard.take_recovery_notice();
    let defer_until_worker_handshake = startup_guard.has_pending_backup_cleanup();
    let guard = RefCell::new(startup_guard);
    daemon::host::run_thin_daemon(
        paths,
        cli_data_dir,
        start_minimized,
        false,
        defer_until_worker_handshake,
        || {
            guard
                .borrow_mut()
                .mark_opening_data()
                .map_err(ClipboardXError::from)
        },
        || confirm_startup(&mut guard.borrow_mut(), system, recovery_notice),
    )
    .inspect_err(|err| guard.borrow_mut().mark_startup_failed(&err.to_string()))
}

pub fn parse_cli_paste_slot_or_report(args: &[String]) -> Result<Option<u8>, ExitCode> {
    match daemon::parse_paste_slot_arg(args) {
        daemon::PasteSlotCliArg::NotProvided => Ok(None),
        daemon::PasteSlotCliArg::Slot(slot) => Ok(Some(slot)),
        daemon::PasteSlotCliArg::Invalid => {
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX: invalid --paste-slot value (expected an integer between 1 and 9)"
            );
            Err(ExitCode::FAILURE)
        }
    }
}

pub enum SingleInstanceAttempt {
    Acquired(Box<dyn Send>),
    SignaledExisting,
    SignalFailed(String),
    /// The single-instance lock could not be created/opened due to an OS I/O failure; this is
    /// NOT "another instance is running" and must abort startup without sending a wakeup.
    LockFailed,
}

pub fn acquire_or_wake(
    platform: &PlatformBundle,
    toggle_requested: bool,
    paste_slot: Option<u8>,
) -> SingleInstanceAttempt {
    match platform.desktop.try_acquire_single_instance_checked() {
        Ok(Some(guard)) => return SingleInstanceAttempt::Acquired(guard),
        Ok(None) => {}
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX failed to acquire single-instance lock: {err}"
            );
            return SingleInstanceAttempt::LockFailed;
        }
    }
    let paths = match AppPaths::resolve_default() {
        Ok(paths) => paths,
        Err(err) => return SingleInstanceAttempt::SignalFailed(err.to_string()),
    };
    let sig = wakeup_signal_kind(toggle_requested, paste_slot);
    if platform.desktop.send_wakeup_fast(&paths.data_dir, sig) {
        return SingleInstanceAttempt::SignaledExisting;
    }
    match send_single_instance_wakeup(&paths.data_dir, sig) {
        Ok(()) => SingleInstanceAttempt::SignaledExisting,
        Err(err) => SingleInstanceAttempt::SignalFailed(err.to_string()),
    }
}

pub const fn wakeup_signal_kind(
    toggle_requested: bool,
    paste_slot: Option<u8>,
) -> SingleInstanceWakeup {
    if let Some(slot) = paste_slot {
        SingleInstanceWakeup::PasteSlot(slot)
    } else if toggle_requested {
        SingleInstanceWakeup::Toggle
    } else {
        SingleInstanceWakeup::Wake
    }
}

pub fn build_relaunch_args(args: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    for (arg, value) in cli_options(args) {
        if arg == "--data-dir"
            && let Some(path) = value
        {
            kept.push(arg.to_owned());
            kept.push(path.to_owned());
        } else if arg.starts_with("--data-dir=") {
            kept.push(arg.to_owned());
        }
    }
    kept
}

fn resolve_relaunch_executable(explicit_target: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(explicit) = explicit_target.filter(|p| !p.as_os_str().is_empty()) {
        return Some(cbx_runtime::daemon::shared::strip_cbx_prev_backup_suffix(
            explicit,
        ));
    }
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        let candidate =
            cbx_runtime::daemon::shared::strip_cbx_prev_backup_suffix(PathBuf::from(appimage));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    cbx_runtime::daemon::shared::initial_launch_executable()
        .or_else(|| std::env::current_exe().ok())
        .map(cbx_runtime::daemon::shared::strip_cbx_prev_backup_suffix)
}

/// Startup-session, rolling-log, and single-instance locks MUST be dropped before this call so the
/// successor acquires all locks cleanly and inherits a clean-room host loader environment.
///
/// Returns `Ok(false)` when no relaunch was requested, `Ok(true)` when the successor spawned,
/// or `Err` when a requested relaunch could not resolve or spawn the target executable.
pub fn relaunch_if_requested(
    cli_args: &[String],
    system: &dyn SystemBackend,
) -> Result<bool, String> {
    let Some(explicit_target) = cbx_runtime::daemon::shared::take_relaunch_request_on_exit() else {
        return Ok(false);
    };
    let Some(exe) = resolve_relaunch_executable(explicit_target) else {
        return Err("could not resolve relaunch executable path".to_owned());
    };
    let mut cmd = std::process::Command::new(&exe);
    cmd.args(build_relaunch_args(cli_args));
    system.configure_external_child_command(&mut cmd);
    cmd.spawn()
        .map(|_| true)
        .map_err(|err| format!("failed to spawn relaunch target `{}`: {err}", exe.display()))
}

pub struct TempSmokeDirGuard(Option<PathBuf>);

impl Drop for TempSmokeDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

pub fn smoke_dir(data_dir: Option<PathBuf>, prefix: &str) -> (PathBuf, TempSmokeDirGuard) {
    if let Some(dir) = data_dir {
        return (dir, TempSmokeDirGuard(None));
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("{prefix}_{}_{nanos}", std::process::id()));
    (dir.clone(), TempSmokeDirGuard(Some(dir)))
}

pub fn smoke_watchdog(name: &str, seconds: u64, message: &'static str) -> Arc<AtomicBool> {
    let completed = Arc::new(AtomicBool::new(false));
    let watchdog_done = Arc::clone(&completed);
    if let Err(err) = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(seconds));
            if !watchdog_done.load(Ordering::Acquire) {
                let _ = writeln!(std::io::stderr(), "{message}");
                std::process::exit(2);
            }
        })
    {
        let _ = writeln!(
            std::io::stderr(),
            "smoke_watchdog({name}): failed to spawn watchdog thread: {err}"
        );
    }
    completed
}

pub fn run_daemon_smoke_test(data_dir_override: Option<PathBuf>) -> ExitCode {
    let (data_dir, _cleanup_guard) = smoke_dir(data_dir_override, "clipboardx_daemon_smoke");
    let completed = smoke_watchdog(
        "clipboardx-daemon-smoke-watchdog",
        30,
        "CLIPBOARDX_DAEMON_SMOKE_TIMEOUT: thin daemon smoke test did not finish within 30s",
    );
    let paths = AppPaths::from_root(data_dir.clone());
    let _log_guard =
        logging::init_logging_at_with_role(&paths.logs_dir, logging::LogProcessRole::Daemon);
    let outcome =
        daemon::host::run_thin_daemon(paths, Some(&data_dir), true, true, false, || Ok(()), || {});
    completed.store(true, Ordering::Release);
    match outcome {
        Ok(code) => {
            let _ = writeln!(std::io::stdout(), "CLIPBOARDX_DAEMON_SMOKE_OK");
            code
        }
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "CLIPBOARDX_DAEMON_SMOKE_ERR: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod relaunch_tests {
    use std::path::PathBuf;

    use cbx_platform::PlatformBundle;

    use super::*;

    #[test]
    fn counterexample_relaunch_missing_executable_returns_error() {
        let _guard = cbx_runtime::daemon::shared::relaunch_test_guard();
        let _ = cbx_runtime::daemon::shared::take_relaunch_request_on_exit();
        let missing =
            std::env::temp_dir().join(format!("cbx_missing_relaunch_bin_{}", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        cbx_runtime::daemon::shared::request_relaunch_on_exit(Some(missing));
        let platform = PlatformBundle::detect();
        let res = relaunch_if_requested(&["clipboardx".to_owned()], platform.system.as_ref());
        assert!(
            res.is_err(),
            "relaunch must return Err so main/daemon_main exit non-zero when spawn fails"
        );

        // Control: no relaunch requested returns Ok(false).
        let none_res = relaunch_if_requested(&["clipboardx".to_owned()], platform.system.as_ref());
        assert_eq!(none_res, Ok(false));

        // Verify resolve_relaunch_executable strips `.cbx-prev` suffix cleanly.
        let suffixed = PathBuf::from("/tmp/ClipboardX.AppImage.cbx-prev");
        assert_eq!(
            resolve_relaunch_executable(Some(suffixed)),
            Some(PathBuf::from("/tmp/ClipboardX.AppImage"))
        );
    }
}
