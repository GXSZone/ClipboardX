#![forbid(unsafe_code)]

//! Zero-GPU resident thin daemon binary (`clipboardx-daemon`).
//!
//! Built with `--no-default-features` (no `gpui-kit`, `cbx-ui-primitives`, `wgpu`, `naga`,
//! `fontconfig`, `wayland-client`, or `mimalloc`), eliminating megabytes of ELF Full RELRO
//! `.data.rel.ro` dirty pages and per-thread allocator arenas so standby memory stays in the
//! single-digit MiB range while spawning the sibling `clipboardx --ui-worker` strictly on demand.

pub mod daemon;
pub mod diagnose;
pub mod i18n;
pub mod logging;

/// Minimal zero-GUI runtime module facade sharing the exact storage boundary, confidential
/// scrubber, and background worker modules with `clipboardx` without importing any UI toolkit.
pub mod runtime {
    pub(crate) mod background_workers;
    pub(crate) mod confidential_scrubber;
    pub(crate) mod storage_worker;

    pub(crate) mod config_persister {
        pub(crate) use crate::daemon::shared::should_skip_captured_payload;
    }

    /// Minimal UI event placeholder consumed by shared clipboard/OCR background workers.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum UiEvent {
        HistoryUpdated,
    }

    pub(crate) use crate::daemon::shared::{
        UiWakeupSlot, dir_size, take_relaunch_on_exit, trigger_ui_wakeup,
    };
}

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use cbx_engine::AppPaths;
use cbx_model::SingleInstanceWakeup;
use cbx_platform::{PlatformBundle, send_single_instance_wakeup};
use cbx_updater::{UpdateRecoveryNotice, begin_startup_session, handle_updater_cli_args};

fn run_native_ocr_worker_and_exit() -> ! {
    let mut png_bytes = Vec::new();
    let provider = PlatformBundle::detect().system.native_ocr_provider();
    let exit_code = match std::io::stdin().read_to_end(&mut png_bytes) {
        Ok(_) => match provider.recognize_png(&png_bytes, None) {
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

fn present_update_recovery_notice(notice: &UpdateRecoveryNotice) {
    let title = crate::t!("settings.about.recovery_title");
    let message = crate::t!(
        "settings.about.recovery_message",
        error = notice.error_message,
        path = notice.retained_previous_path.display()
    );
    let reveal = crate::t!("settings.about.recovery_reveal");
    let bundle = PlatformBundle::detect();
    let system = bundle.system.as_ref();
    if let Ok(true) = system.show_native_confirm_dialog(&title, &message, &reveal) {
        let _ = notice.reveal_retained_backup(system);
    }
}

fn build_relaunch_args(args: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--data-dir" {
            if let Some(val) = iter.next() {
                kept.push("--data-dir".to_owned());
                kept.push(val.clone());
            }
        } else if arg.starts_with("--data-dir=") {
            kept.push(arg.clone());
        }
    }
    kept
}

fn resolve_relaunch_executable() -> Option<PathBuf> {
    if let Some(appimage) = std::env::var_os("APPIMAGE").filter(|v| !v.is_empty()) {
        let candidate = PathBuf::from(appimage);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    std::env::current_exe().ok()
}

fn delegate_to_ui_binary(cli_args: &[String]) -> ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        return ExitCode::FAILURE;
    };
    let ui_bin = daemon::resolve_sibling_ui_binary(&exe);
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

struct TempSmokeDirGuard(Option<PathBuf>);

impl Drop for TempSmokeDirGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn run_daemon_smoke_test(data_dir_override: Option<PathBuf>) -> ExitCode {
    let (data_dir, _cleanup_guard) = match data_dir_override {
        Some(dir) => (dir, TempSmokeDirGuard(None)),
        None => {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "clipboardx_daemon_smoke_{}_{nanos}",
                std::process::id()
            ));
            (dir.clone(), TempSmokeDirGuard(Some(dir)))
        }
    };

    let completed = Arc::new(AtomicBool::new(false));
    let watchdog_done = Arc::clone(&completed);
    let _ = std::thread::Builder::new()
        .name("clipboardx-daemon-smoke-watchdog".to_owned())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(30));
            if !watchdog_done.load(Ordering::Acquire) {
                let _ = writeln!(
                    std::io::stderr(),
                    "CLIPBOARDX_DAEMON_SMOKE_TIMEOUT: thin daemon smoke test did not finish within 30s"
                );
                std::process::exit(2);
            }
        });

    let paths = AppPaths::from_root(data_dir.clone());
    let _log_guard = logging::init_logging_at(&paths.logs_dir);
    let outcome =
        daemon::host::run_thin_daemon(paths, Some(&data_dir), true, true, || Ok(()), || {});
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

const fn wakeup_signal_kind(toggle_requested: bool) -> SingleInstanceWakeup {
    if toggle_requested {
        SingleInstanceWakeup::Toggle
    } else {
        SingleInstanceWakeup::Wake
    }
}

fn should_delegate_cli_to_gui(cli_args: &[String]) -> bool {
    cli_args
        .iter()
        .skip(1)
        .any(|arg| arg == "--smoke-test" || arg == daemon::UI_WORKER_CLI_FLAG)
}

fn main() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--native-ocr-worker")) {
        run_native_ocr_worker_and_exit();
    }

    let cli_args: Vec<String> = std::env::args().collect();
    if let Some(early) = daemon::detect_early_cli_action(&cli_args) {
        let bin_name = daemon::cli_binary_display_name(&cli_args, "clipboardx-daemon");
        let text = match early {
            daemon::EarlyCliAction::Help => {
                daemon::format_cli_help(&bin_name, env!("CARGO_PKG_VERSION"))
            }
            daemon::EarlyCliAction::Version => {
                daemon::format_cli_version(&bin_name, env!("CARGO_PKG_VERSION"))
            }
        };
        let _ = writeln!(std::io::stdout(), "{text}");
        let _ = std::io::stdout().flush();
        return ExitCode::SUCCESS;
    }
    if cli_args.iter().skip(1).any(|arg| arg == "--diagnose") {
        let paths = AppPaths::resolve_default().ok();
        let platform = PlatformBundle::detect();
        let report = diagnose::collect_diagnostic_report(&platform, paths.as_ref());
        let markdown = diagnose::format_diagnostic_markdown(&report);
        let _ = writeln!(std::io::stdout(), "{markdown}");
        let _ = std::io::stdout().flush();
        return ExitCode::SUCCESS;
    }

    if should_delegate_cli_to_gui(&cli_args) {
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

    let toggle_requested = cli_args.iter().skip(1).any(|arg| arg == "--toggle");
    let start_minimized = daemon::is_start_minimized_requested(&cli_args, toggle_requested);

    let Some(instance_guard) = platform.desktop.try_acquire_single_instance() else {
        if let Ok(paths) = AppPaths::resolve_default() {
            let sig = wakeup_signal_kind(toggle_requested);
            if !platform.desktop.send_wakeup_fast(&paths.data_dir, sig) {
                let _ = send_single_instance_wakeup(&paths.data_dir, sig);
            }
        }
        return ExitCode::SUCCESS;
    };

    let paths = match AppPaths::reconcile_startup_migration_and_resolve() {
        Ok((paths, _notice)) => paths,
        Err(err) => {
            let _ = writeln!(
                std::io::stderr(),
                "ClipboardX daemon failed to resolve data directory: {err}"
            );
            return ExitCode::FAILURE;
        }
    };

    let log_guard = logging::init_logging_at(&paths.logs_dir);
    let mut startup_guard = begin_startup_session(&paths.data_dir);
    if startup_guard.should_abort_startup() {
        tracing::error!("invalid ClipboardX update startup request");
        return ExitCode::FAILURE;
    }

    let recovery_notice = startup_guard.take_recovery_notice();
    let startup_guard_cell = std::cell::RefCell::new(startup_guard);
    let data_dir_ref: Option<&Path> = cli_data_dir.as_deref();
    let result = daemon::host::run_thin_daemon(
        paths,
        data_dir_ref,
        start_minimized,
        false,
        || {
            startup_guard_cell
                .borrow_mut()
                .mark_opening_data()
                .map_err(cbx_model::ClipboardXError::from)
        },
        || {
            startup_guard_cell.borrow_mut().confirm_startup_ready();
            if let Some(notice) = recovery_notice {
                std::thread::spawn(move || present_update_recovery_notice(&notice));
            }
        },
    );

    let exit_code = match result {
        Ok(code) => code,
        Err(err) => {
            let err_text = err.to_string();
            startup_guard_cell
                .borrow_mut()
                .mark_startup_failed(&err_text);
            tracing::error!(error = %err, "ClipboardX zero-GPU thin daemon failed");
            let _ = writeln!(std::io::stderr(), "ClipboardX failed to initialize: {err}");
            ExitCode::FAILURE
        }
    };

    drop(log_guard);
    drop(instance_guard);
    if runtime::take_relaunch_on_exit()
        && let Some(exe) = resolve_relaunch_executable()
    {
        let mut cmd = Command::new(exe);
        cmd.args(build_relaunch_args(&cli_args));
        let _ = cmd.spawn();
    }

    exit_code
}
